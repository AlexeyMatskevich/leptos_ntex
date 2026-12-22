// What an HTTP client that asks a route of the adapter that serves stored
// files for a file of the site gets: the representation of the file that
// the path names, by the conditions, the range and the codings of the request.
use super::*;
use crate::tests::support::{
    http::{
        Call, Snapshot, contain, field, have_body, have_field_names, have_header,
        have_header_lines, have_header_members, have_status, omit,
    },
    root::TempRoot,
};
use lets_expect::lets_expect;
use ntex::{
    http::{
        Method as HttpMethod, StatusCode,
        body::{BodySize, MessageBody},
        header,
    },
    web::{App as NtexApp, test},
};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// The route of the adapter that answers a case of [`response_to`].
enum FileRoute {
    /// `file_and_error_handler` at `/{tail}*`.
    Fallback,
    /// `file_and_error_handler_with_context` at `/{tail}*`, whose context
    /// does what the value says.
    FallbackWithContext(FallbackContext),
    /// `site_pkg_dir_service` of the directory `assets` of the site root.
    Package,
}

/// What the context of the file fallback does through `ResponseOptions`:
/// it sets `status`, when that is set, then makes `writes` in order.
#[derive(Clone, Default)]
struct FallbackContext {
    status: Option<StatusCode>,
    writes: Vec<HeaderWrite>,
}

#[derive(Clone, Copy)]
enum HeaderWrite {
    /// `ResponseOptions::append_header` of the name and the bytes.
    Append(&'static str, &'static [u8]),
    /// `ResponseOptions::insert_header` of the name and the bytes.
    Insert(&'static str, &'static [u8]),
}

/// The writes of a context that appends two cookies and inserts
/// `x-context: yes`.
const COOKIES_AND_A_FIELD: [HeaderWrite; 3] = [
    HeaderWrite::Append("set-cookie", b"session=one; HttpOnly"),
    HeaderWrite::Append("set-cookie", b"csrf=two; SameSite=Lax"),
    HeaderWrite::Insert("x-context", b"yes"),
];

impl FallbackContext {
    /// The context without a status whose writes are `writes`.
    fn writing(writes: &[HeaderWrite]) -> Self {
        Self {
            status: None,
            writes: writes.to_vec(),
        }
    }

    /// The context that sets `status` and writes nothing.
    fn setting(status: StatusCode) -> Self {
        Self {
            status: Some(status),
            writes: Vec::new(),
        }
    }

    /// Does what the value says through the `ResponseOptions` of the request.
    fn apply(&self) {
        let options = || use_context::<crate::ResponseOptions>().unwrap();
        if let Some(status) = self.status {
            options().set_status(status);
        }
        for write in &self.writes {
            let value = |bytes| header::HeaderValue::from_bytes(bytes).unwrap();
            match *write {
                HeaderWrite::Append(name, bytes) => {
                    options().append_header(header::HeaderName::from_static(name), value(bytes));
                }
                HeaderWrite::Insert(name, bytes) => {
                    options().insert_header(header::HeaderName::from_static(name), value(bytes));
                }
            }
        }
    }
}

/// An entry of the directory of a case of [`response_to`], whose directory
/// `public` is the site root.
#[derive(Clone, Copy)]
enum SiteEntry {
    /// A file of the site root: its path below the root and its content.
    File(&'static str, &'static str),
    /// The same, last modified at the moment.
    Dated(&'static str, &'static str, SystemTime),
    /// A file beside the site root, outside it: its name and its content.
    Outside(&'static str, &'static str),
    /// A symlink of the site root at the path to the file of the name
    /// beside the root.
    #[cfg(all(test, unix))]
    LinkOutside(&'static str, &'static str),
    /// A symlink of the site root at the path whose target is the second
    /// path, written as it is; its directory is made by an entry before it.
    #[cfg(all(test, unix))]
    Link(&'static str, &'static str),
    /// A symlink of the site root at the first path whose target is the
    /// second path below the root, written as an absolute path that starts
    /// with the path of the root as the application is given it.
    #[cfg(all(test, unix))]
    LinkWithin(&'static str, &'static str),
}

/// `Sun, 06 Nov 1994 08:49:37 GMT`, the time of modification of the dated
/// files of the specs below.
fn the_date() -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(784_111_777)
}

/// A new site root, the directory `public` of a new temporary directory,
/// with the entries `site`.
fn site_root(site: Vec<SiteEntry>) -> std::path::PathBuf {
    let parent = TempRoot::new("file_fallback");
    let root = parent.join("public");
    std::fs::create_dir_all(&root).unwrap();
    let write = |path: &std::path::Path, content: &str| {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    };
    for entry in site {
        match entry {
            SiteEntry::File(path, content) => write(&root.join(path), content),
            SiteEntry::Dated(path, content, moment) => {
                write(&root.join(path), content);
                std::fs::File::open(root.join(path))
                    .unwrap()
                    .set_times(std::fs::FileTimes::new().set_modified(moment))
                    .unwrap();
            }
            SiteEntry::Outside(name, content) => write(&parent.join(name), content),
            #[cfg(all(test, unix))]
            SiteEntry::LinkOutside(path, name) => {
                std::os::unix::fs::symlink(parent.join(name), root.join(path)).unwrap();
            }
            #[cfg(all(test, unix))]
            SiteEntry::Link(path, target) => {
                std::os::unix::fs::symlink(target, root.join(path)).unwrap()
            }
            #[cfg(all(test, unix))]
            SiteEntry::LinkWithin(path, target) => {
                std::os::unix::fs::symlink(root.join(target), root.join(path)).unwrap()
            }
        }
    }
    root
}

/// The status of the default services of the applications of the specs
/// below, which the services of the adapter that they mount do not answer
/// with.
const UNTAKEN: StatusCode = StatusCode::MISDIRECTED_REQUEST;

/// The default service of the applications of the specs below and of their
/// package scope.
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

/// The application over the site root `root` whose one service of the
/// adapter is the one of `route`, and whose default service is [`untaken`].
async fn application(
    root: &std::path::Path,
    route: FileRoute,
) -> ntex::service::Pipeline<
    ntex::http::Request,
    ntex::http::Response,
    impl std::fmt::Debug + 'static,
> {
    let options = |pkg: &str| {
        LeptosOptions::builder()
            .output_name("file_fallback")
            .site_root(root.to_string_lossy().into_owned())
            .site_pkg_dir(pkg.to_owned())
            .build()
    };
    let shell = |_: LeptosOptions| view! { <h1>"Not Found Shell"</h1> };
    let app = NtexApp::new()
        .with_config(ntex::web::WebAppConfig::new().set_value(options("")))
        .default_service(ntex::web::to(untaken));
    let app = match route {
        FileRoute::Fallback => app.route(
            "/{tail}*",
            crate::file_and_error_handler::<_, (), ()>(shell),
        ),
        FileRoute::FallbackWithContext(context) => app.route(
            "/{tail}*",
            crate::file_and_error_handler_with_context(move || context.apply(), shell),
        ),
        FileRoute::Package => app.service(package_scope(&options("assets"))),
    };
    test::init_service(app).await
}

/// The response of the application of `site` and `route` to `call`.
async fn response_to(site: Vec<SiteEntry>, route: FileRoute, call: Call) -> Snapshot {
    let app = application(&site_root(site), route).await;
    support::http::call(&app, call).await
}

/// The response of the application of `site` and `route` to `call` with one
/// more line of the field `validator` after its own lines: the `ETag` of the
/// response of the same application to a GET of the target of `call`
/// without header lines.
async fn response_with_the_current_etag_in(
    site: Vec<SiteEntry>,
    route: FileRoute,
    call: Call,
    validator: &'static str,
) -> Snapshot {
    let app = application(&site_root(site), route).await;
    let first = support::http::call(&app, Call::get(call.target.clone())).await;
    let [etag] = first.head.values("etag")[..] else {
        panic!(
            "the case needs the one ETag of a GET of {}, which gave the head {:?}",
            call.target, first.head
        );
    };
    let etag = etag.to_vec();
    support::http::call(&app, call.header(validator, etag)).await
}

/// The call of `method` at `target` with the header lines `lines`, in order.
fn request(
    method: &'static str,
    target: &'static str,
    lines: impl IntoIterator<Item = (&'static str, &'static str)>,
) -> Call {
    lines.into_iter().fold(
        Call {
            method,
            target: target.to_owned(),
            ..Call::default()
        },
        |call, (name, value)| call.header(name, value),
    )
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

lets_expect! {
    expect(support::runtime::run(move || response_to(site, route, call))) as the_fallback_response {
        let site = vec![
            SiteEntry::File("hello.txt", "world!"),
            SiteEntry::File("assets/css/app.css", "body{color:red}"),
            SiteEntry::File(".well-known/acme-challenge/token", "acme-proof"),
        ];
        let route = FileRoute::FallbackWithContext(FallbackContext::default());
        let call = Call::get("/hello.txt");
        to serves_the_file { have_status(200), have_body("world!") }
        to reports_the_file_mime { have_header("content-type", Some("text/plain")) }
        when the_method_is_head {
            let call = Call::head("/hello.txt");
            to preserves_get_status_and_mime { have_status(200), have_header("content-type", Some("text/plain")) }
        }
        when additional_context_sets_a_header {
            let route = FileRoute::FallbackWithContext(FallbackContext::writing(&COOKIES_AND_A_FIELD));
            to applies_the_header_on_a_file_hit { have_header("x-context", Some("yes")) }
        }
        when the_target_is_missing {
            let call = Call::get("/missing");
            to renders_the_404_shell { have_status(404), contain("Not Found Shell") }
            when the_method_is_head {
                let call = Call::head("/missing");
                to preserves_the_404_mime { have_status(404), have_header("content-type", Some("text/html; charset=utf-8")) }
            }
            when additional_context_sets_a_header {
                let route = FileRoute::FallbackWithContext(FallbackContext::writing(&COOKIES_AND_A_FIELD));
                to applies_the_header_on_the_shell { have_status(404), have_header("x-context", Some("yes")) }
            }
        }
        when the_missing_target_is_nested {
            let call = Call::get("/deep/missing/page");
            to reaches_the_shell { have_status(404), contain("Not Found Shell") }
        }
        when the_target_is_nested_css {
            let call = Call::get("/assets/css/app.css");
            to serves_the_nested_file { have_status(200), have_body("body{color:red}") }
        }
        when a_single_dot_segment_comes_before_the_file {
            let call = Call::get("/./hello.txt");
            to serves_the_file { have_status(200), have_body("world!") }
            when the_method_is_head {
                let call = Call::head("/./hello.txt");
                to answers_with_the_head_of_the_file { have_status(200), have_body("world!"), have_header("content-type", Some("text/plain")) }
            }
        }
        when a_letter_of_the_file_name_is_percent_encoded {
            let call = Call::get("/hell%6F.txt");
            to serves_the_file { have_status(200), have_body("world!") }
            when the_method_is_head {
                let call = Call::head("/hell%6F.txt");
                to answers_with_the_head_of_the_file { have_status(200), have_body("world!"), have_header("content-type", Some("text/plain")) }
            }
        }
        when the_target_is_a_well_known_resource {
            let call = Call::get("/.well-known/acme-challenge/token");
            to serves_the_proof { have_status(200), have_body("acme-proof") }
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
    /// The status of the answer, and whether its body holds the loaded
    /// shell.
    answer: (u16, bool),
}

/// What the application of `file_and_error_handler_with_context` at
/// `/{tail}*` over an empty site root reads from its options for a request
/// of `method` to `/missing`, and the status and the shell of the answer,
/// when it does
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
        let body = test::read_body(response).await;
        (
            status,
            String::from_utf8_lossy(&body).contains(LOADED_SHELL),
        )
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
    let read = reads.lock().unwrap().clone();
    ShellReads { read, answer }
}

// The options that the application of the shell of the file fallback reads
// hold only what it wrote there: the `404` of a shell whose application left
// the status unset or set `200` is the status of the answer alone.
lets_expect! {
    expect(support::runtime::run(move || shell_reading_its_options(set, method))) as the_response_options_that_the_application_of_the_shell_reads {
        let set = ShellStatus::Unset;
        let method = HttpMethod::GET;

        to are_empty_at_each_read_and_the_answer_is_404 {
            equal(ShellReads { read: vec![Some((None, 0)), Some((None, 0)), Some((None, 0))], answer: (404, true) })
        }

        when the_context_sets_200 {
            let set = ShellStatus::SetByTheContext(StatusCode::OK);
            to are_empty_in_the_context_and_hold_200_after_it_and_the_answer_is_404 {
                equal(ShellReads { read: vec![Some((None, 0)), Some((Some(200), 0)), Some((Some(200), 0))], answer: (404, true) })
            }
        }

        when the_context_sets_a_status_that_leaves_the_shell_its_content {
            let set = ShellStatus::SetByTheContext(StatusCode::ACCEPTED);
            to are_empty_in_the_context_and_hold_that_status_after_it_and_the_answer_has_it {
                equal(ShellReads { read: vec![Some((None, 0)), Some((Some(202), 0)), Some((Some(202), 0))], answer: (202, true) })
            }
        }

        when the_shell_sets_a_status_once_its_resource_is_loaded {
            let set = ShellStatus::SetOnceLoaded(StatusCode::FOUND);
            to are_empty_at_each_read_before_it_and_the_answer_has_that_status {
                equal(ShellReads { read: vec![Some((None, 0)), Some((None, 0)), Some((None, 0))], answer: (302, true) })
            }
        }

        when the_request_is_head {
            let method = HttpMethod::HEAD;

            to are_empty_at_each_read_and_the_answer_is_404 {
                equal(ShellReads { read: vec![Some((None, 0)), Some((None, 0)), Some((None, 0))], answer: (404, true) })
            }

            when the_context_sets_200 {
                let set = ShellStatus::SetByTheContext(StatusCode::OK);
                to are_empty_in_the_context_and_hold_200_after_it_and_the_answer_is_404 {
                    equal(ShellReads { read: vec![Some((None, 0)), Some((Some(200), 0)), Some((Some(200), 0))], answer: (404, true) })
                }
            }

            when the_context_sets_a_status_that_leaves_the_shell_its_content {
                let set = ShellStatus::SetByTheContext(StatusCode::ACCEPTED);
                to are_empty_in_the_context_and_hold_that_status_after_it_and_the_answer_has_it {
                    equal(ShellReads { read: vec![Some((None, 0)), Some((Some(202), 0)), Some((Some(202), 0))], answer: (202, true) })
                }
            }

            when the_shell_sets_a_status_once_its_resource_is_loaded {
                let set = ShellStatus::SetOnceLoaded(StatusCode::FOUND);
                to are_empty_at_each_read_before_it_and_the_answer_has_that_status {
                    equal(ShellReads { read: vec![Some((None, 0)), Some((None, 0)), Some((None, 0))], answer: (302, true) })
                }
            }
        }
    }
}

/// An answer of the shell unlike the status that its context set.
#[derive(Debug, PartialEq)]
struct UnlikeTheStatusSet {
    /// The status that the context set.
    set: u16,
    /// The status of the answer.
    answered: u16,
    /// Whether the answer carries the shell.
    shell: bool,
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
async fn shell_answers_unlike_the_status_set() -> Vec<UnlikeTheStatusSet> {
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
            unlike.push(UnlikeTheStatusSet {
                set: code,
                answered: status,
                shell,
            });
        }
    }
    unlike
}

lets_expect! {
    expect(support::runtime::run(shell_answers_unlike_the_status_set)) as the_shell_whose_context_sets_a_status_that_leaves_it_its_content {
        to answers_with_that_status_and_the_shell { equal(Vec::<UnlikeTheStatusSet>::new()) }
    }
}

lets_expect! {
    expect(support::runtime::run(move || response_to(site, route, call))) as the_rejected_file_path_response {
        let site = vec![
            SiteEntry::Outside("secret.txt", "SECRET"),
            SiteEntry::File(".env", "SECRET"),
            SiteEntry::File("subdir/.env", "SECRET"),
            SiteEntry::File("\u{200C}.env", "SECRET"),
            SiteEntry::File("assets/\u{FEFF}.env", "SECRET"),
            SiteEntry::File("hello.txt", "world!"),
        ];
        let route = FileRoute::FallbackWithContext(FallbackContext::default());
        let target = "/../secret.txt";
        let call = Call::get(target);
        to rejects_parent_traversal { answered_as(Answered::refusal(404)), have_header("content-type", None), have_body("") }
        when the_method_is_head {
            let call = Call::head(target);
            to rejects_parent_traversal { answered_as(Answered::refusal(404)), have_header("content-type", None), have_body("") }
        }
        when parent_is_percent_encoded {
            let target = "/%2e%2e/secret.txt";
            to rejects_encoded_parent { answered_as(Answered::refusal(404)), have_header("content-type", None), have_body("") }
            when the_method_is_head {
                let call = Call::head(target);
                to rejects_encoded_parent { answered_as(Answered::refusal(404)), have_header("content-type", None), have_body("") }
            }
        }
        when the_path_has_an_absolute_root_shape {
            let target = "/etc/passwd";
            to stays_in_the_site_root { have_status(404), contain("Not Found Shell"), omit("root:") }
        }
        when the_target_is_a_dotfile {
            let target = "/.env";
            to hides_the_file { have_status(404), contain("Not Found Shell"), omit("SECRET") }
        }
        when the_dotfile_is_nested {
            let target = "/subdir/.env";
            to hides_the_file { have_status(404), contain("Not Found Shell"), omit("SECRET") }
        }
        when a_code_point_that_hfs_plus_ignores_comes_before_the_dot {
            let target = "/%E2%80%8C.env";
            to hides_the_file { have_status(404), contain("Not Found Shell"), omit("SECRET") }
        }
        when the_dotfile_is_in_the_package_directory_behind_a_code_point_that_hfs_plus_ignores {
            let route = FileRoute::Package;
            let target = "/assets/%EF%BB%BF.env";
            to hides_the_file { answered_as(Answered::refusal(404)), omit("SECRET") }
        }
        when the_separator_is_encoded {
            let target = "/subdir%2F.env";
            to hides_the_file { have_status(404), contain("Not Found Shell"), omit("SECRET") }
        }
        when the_path_contains_a_nul {
            let target = "/hello%00hidden.txt";
            to rejects_the_path { have_status(404), contain("Not Found Shell"), omit("world!") }
        }
        when the_target_is_the_root_directory {
            let target = "/";
            to renders_the_shell { have_status(404), contain("Not Found Shell") }
        }
    }
}

#[cfg(all(test, unix))]
lets_expect! {
    expect(support::runtime::run(move || response_to(site, route, call))) as the_external_symlink_response {
        let site = vec![
            SiteEntry::Outside("secret.txt", "SECRET"),
            SiteEntry::File("plain.txt", "FILE site"),
            SiteEntry::File("assets/plain.txt", "FILE package"),
            SiteEntry::LinkOutside("escape.txt", "secret.txt"),
            SiteEntry::LinkOutside("assets/escape.txt", "secret.txt"),
            SiteEntry::Link("assets/up.txt", "../plain.txt"),
            SiteEntry::Link("assets/alias.txt", "plain.txt"),
            SiteEntry::LinkWithin("assets/absolute.txt", "assets/plain.txt"),
        ];
        let route = FileRoute::FallbackWithContext(FallbackContext::default());
        let call = Call::get("/escape.txt");
        to keeps_the_external_file_private { have_status(404), contain("Not Found Shell"), omit("SECRET") }
        when the_symlink_is_in_the_package_directory {
            let route = FileRoute::Package;
            let call = Call::get("/assets/escape.txt");
            to keeps_the_external_file_private { answered_as(Answered::refusal(404)), omit("SECRET") }
            when its_target_is_a_file_of_the_site_root_outside_the_package_directory {
                let call = Call::get("/assets/up.txt");
                to keeps_the_file_of_the_site_root_private { answered_as(Answered::refusal(404)), omit("FILE site") }
            }
            when its_target_is_a_file_of_the_package_directory {
                let call = Call::get("/assets/alias.txt");
                to serves_the_target { have_status(200), have_body("FILE package") }
                when the_target_is_written_as_an_absolute_path {
                    let call = Call::get("/assets/absolute.txt");
                    to serves_the_target { have_status(200), have_body("FILE package") }
                }
            }
        }
    }
}

// A request for a file whose precompressed siblings are stored is served the
// one of the stored codings that its Accept-Encoding selects.
lets_expect! {
    expect(support::runtime::run(move || response_to(site, route, call))) as the_negotiated_file_response {
        let site = vec![
            SiteEntry::File("app.js", "console.log('plain');"),
            SiteEntry::File("app.js.br", "br-bytes"),
            SiteEntry::File("app.js.gz", "gzip-bytes"),
            SiteEntry::File("brotli-only.js", "console.log('brotli only');"),
            SiteEntry::File("brotli-only.js.br", "brotli-only-br-bytes"),
            SiteEntry::File("assets/app.js", "console.log('plain');"),
            SiteEntry::File("assets/app.js.br", "br-bytes"),
            SiteEntry::File("assets/app.js.gz", "gzip-bytes"),
        ];
        let route = FileRoute::FallbackWithContext(FallbackContext::default());
        let target = "/app.js";
        let encodings = Some("");
        let call = request("GET", target, encodings.map(|value| ("accept-encoding", value)));
        to serves_identity { have_status(200), have_body("console.log('plain');"), have_header("content-encoding", None) }
        to keeps_the_original_mime { have_header("content-type", Some("text/javascript")) }
        to varies_even_when_identity_is_selected { have_field_names("vary", &["accept-encoding"]) }
        when the_request_has_no_accept_encoding {
            let encodings: Option<&str> = None;
            to serves_identity { have_status(200), have_body("console.log('plain');"), have_header("content-encoding", None) }
            to varies_by_accept_encoding { have_field_names("vary", &["accept-encoding"]) }
        }
        when brotli_is_accepted {
            let encodings = Some("br");
            to serves_brotli_bytes { have_status(200), have_body("br-bytes"), have_header("content-encoding", Some("br")) }
            to preserves_mime_and_vary { have_header("content-type", Some("text/javascript")), have_field_names("vary", &["accept-encoding"]) }
            when the_service_is_the_package_scope {
                let route = FileRoute::Package;
                let target = "/assets/app.js";
                to serves_the_same_representation { have_status(200), have_body("br-bytes"), have_header("content-encoding", Some("br")) }
            }
        }
        when only_gzip_is_named {
            let encodings = Some("gzip;q=0.1");
            to serves_gzip { have_body("gzip-bytes"), have_header("content-encoding", Some("gzip")), have_header("content-type", Some("text/javascript")) }
        }
        when gzip_has_a_higher_weight {
            let encodings = Some("gzip;q=1,br;q=0.1");
            to prefers_gzip { have_body("gzip-bytes"), have_header("content-encoding", Some("gzip")) }
        }
        when the_wildcard_has_a_higher_weight_than_named_codings {
            let encodings = Some("*;q=1,br;q=0.1,gzip;q=0.1");
            to serves_brotli_without_an_explicit_identity_preference { have_status(200), have_body("br-bytes"), have_header("content-encoding", Some("br")) }
        }
        when gzip_inherits_the_wildcard_weight {
            let encodings = Some("*;q=1,br;q=0.5");
            to prefers_gzip { have_status(200), have_body("gzip-bytes"), have_header("content-encoding", Some("gzip")) }
        }
        when both_codings_are_refused_despite_the_wildcard {
            let encodings = Some("br;q=0,gzip;q=0,*;q=1");
            to serves_identity { have_status(200), have_body("console.log('plain');"), have_header("content-encoding", None) }
        }
        when identity_is_also_refused {
            let encodings = Some("identity;q=0,*;q=0");
            to reports_no_acceptable_representation { have_status(406), have_body("") }
            when the_service_is_the_package_scope {
                let route = FileRoute::Package;
                let target = "/assets/app.js";
                to reports_the_same_refusal { have_status(406), have_body("") }
            }
        }
        when identity_has_an_explicit_higher_weight {
            let encodings = Some("identity;q=1,br;q=0.1,gzip;q=0.2");
            to prefers_identity { have_body("console.log('plain');"), have_header("content-encoding", None) }
        }
        when identity_and_brotli_have_one_weight {
            let encodings = Some("identity;q=0.5, br;q=0.5");
            to serves_brotli { have_status(200), have_body("br-bytes"), have_header("content-encoding", Some("br")) }
        }
        when identity_has_a_weight_between_those_of_the_codings {
            let encodings = Some("identity;q=0.5, br;q=0.1, gzip;q=0.9");
            to serves_the_coding_above_identity { have_status(200), have_body("gzip-bytes"), have_header("content-encoding", Some("gzip")) }
            when the_file_has_no_gzip_sibling {
                let target = "/brotli-only.js";
                to serves_identity_rather_than_the_coding_below_it { have_status(200), have_body("console.log('brotli only');"), have_header("content-encoding", None) }
            }
        }
        when identity_is_named_beside_a_wildcard_that_refuses_the_rest {
            let encodings = Some("identity;q=0.5, *;q=0");
            to serves_identity { have_status(200), have_body("console.log('plain');"), have_header("content-encoding", None) }
        }
        when a_wildcard_alone_refuses_every_coding {
            let encodings = Some("*;q=0");
            to reports_no_acceptable_representation { have_status(406), have_body("") }
        }
        when its_accept_encoding_has_a_character_outside_ascii {
            let encodings = Some("br, \u{e9}");
            to serves_identity { have_status(200), have_body("console.log('plain');"), have_header("content-encoding", None) }
        }
    }
}

lets_expect! {
    expect(support::runtime::run(move || response_to(site, route, call))) as the_content_encoding_of_a_precompressed_file {
        let site = vec![
            SiteEntry::File("app.js", "console.log('plain');"),
            SiteEntry::File("app.js.br", "br-bytes"),
            SiteEntry::File("app.js.gz", "gzip-bytes"),
            SiteEntry::File("assets/app.js", "console.log('assets plain');"),
            SiteEntry::File("assets/app.js.br", "assets-br-bytes"),
            SiteEntry::File("assets/app.js.gz", "assets-gzip-bytes"),
        ];
        let route = FileRoute::FallbackWithContext(FallbackContext::default());
        let method = "GET";
        let target = "/app.js";
        let encodings = "br";
        let condition = None;
        let call = request(method, target, [("accept-encoding", encodings)].into_iter().chain(condition));
        to is_sent_with_the_representation { have_status(200), have_body("br-bytes"), have_header("content-encoding", Some("br")) }
        when the_method_is_head {
            let method = "HEAD";
            to is_sent_with_the_head_of_the_representation { have_status(200), have_body("br-bytes"), have_header("content-encoding", Some("br")) }
            when the_service_is_the_package_scope {
                let route = FileRoute::Package;
                let target = "/assets/app.js";
                to is_sent_with_its_head_of_the_representation { have_status(200), have_body("assets-br-bytes"), have_header("content-encoding", Some("br")) }
            }
        }
        when a_range_is_served {
            let condition = Some(("range", "bytes=0-1"));
            to is_sent_with_the_part_of_the_representation { have_status(206), have_header("content-encoding", Some("br")) }
            when the_service_is_the_package_scope {
                let route = FileRoute::Package;
                let target = "/assets/app.js";
                to is_sent_with_the_same_part { have_status(206), have_header("content-encoding", Some("br")) }
            }
        }
        when the_copy_of_the_client_is_current {
            let condition = Some(("if-none-match", "*"));
            to is_not_sent_with_a_304 { have_status(304), have_header("content-encoding", None) }
            when the_service_is_the_package_scope {
                let route = FileRoute::Package;
                let target = "/assets/app.js";
                to is_not_sent_with_its_304 { have_status(304), have_header("content-encoding", None) }
            }
        }
        when the_precondition_fails {
            let condition = Some(("if-match", "\"not-current\""));
            to is_not_sent_with_a_412 { have_status(412), have_header("content-encoding", None) }
            when the_service_is_the_package_scope {
                let route = FileRoute::Package;
                let target = "/assets/app.js";
                to is_not_sent_with_its_412 { have_status(412), have_header("content-encoding", None) }
            }
        }
        when the_range_is_unsatisfiable {
            let condition = Some(("range", "bytes=999-"));
            to is_not_sent_with_a_416 { have_status(416), have_header("content-encoding", None) }
            when the_service_is_the_package_scope {
                let route = FileRoute::Package;
                let target = "/assets/app.js";
                to is_not_sent_with_its_416 { have_status(416), have_header("content-encoding", None) }
            }
            when gzip_is_selected {
                let encodings = "gzip";
                to is_not_sent_with_the_416_of_gzip { have_status(416), have_header("content-encoding", None) }
            }
        }
        when the_range_has_a_character_outside_ascii {
            let condition = Some(("range", "bytes=1-2\u{a0}"));
            to is_not_sent_with_a_416 { have_status(416), have_header("content-encoding", None) }
            when the_service_is_the_package_scope {
                let route = FileRoute::Package;
                let target = "/assets/app.js";
                to is_not_sent_with_its_416 { have_status(416), have_header("content-encoding", None) }
            }
        }
        when the_context_of_the_fallback_sets_a_status_with_content {
            let route = FileRoute::FallbackWithContext(FallbackContext::setting(StatusCode::IM_A_TEAPOT));
            to is_sent_with_the_bytes_under_that_status { have_status(418), have_body("br-bytes"), have_header("content-encoding", Some("br")) }
            when the_method_is_head {
                let method = "HEAD";
                to is_sent_with_the_head_under_that_status { have_status(418), have_header("content-encoding", Some("br")) }
            }
            when the_status_is_a_redirection {
                let route = FileRoute::FallbackWithContext(FallbackContext::setting(StatusCode::FOUND));
                to is_sent_with_the_bytes_under_the_redirection { have_status(302), have_body("br-bytes"), have_header("content-encoding", Some("br")) }
                when the_request_has_a_condition {
                    let condition = Some(("if-none-match", "*"));
                    to is_not_sent_with_the_redirection_without_content { have_status(302), have_body(""), have_header("content-encoding", None) }
                }
            }
        }
        when the_context_of_the_fallback_sets_a_status_without_content {
            let route = FileRoute::FallbackWithContext(FallbackContext::setting(StatusCode::NOT_MODIFIED));
            to is_not_sent_with_that_304 { have_status(304), have_body(""), have_header("content-encoding", None) }
            when the_request_has_a_condition {
                let condition = Some(("if-none-match", "*"));
                to is_not_sent_with_that_304 { have_status(304), have_body(""), have_header("content-encoding", None) }
            }
            when the_status_is_204 {
                let route = FileRoute::FallbackWithContext(FallbackContext::setting(StatusCode::NO_CONTENT));
                to is_not_sent_with_that_204 { have_status(204), have_body(""), have_header("content-encoding", None) }
            }
            when the_status_is_205 {
                let route = FileRoute::FallbackWithContext(FallbackContext::setting(StatusCode::RESET_CONTENT));
                to is_not_sent_with_that_205 { have_status(205), have_body(""), have_header("content-encoding", None) }
            }
        }
    }
}

lets_expect! {
    expect(support::runtime::run(move || response_to(site, route, call))) as the_content_type_that_the_context_sets_for_a_found_file {
        let site = vec![SiteEntry::File("hello.txt", "world!")];
        let status: Option<StatusCode> = None;
        let values: &'static [&'static [u8]] = &[b"text/x-app"];
        let route = FileRoute::FallbackWithContext(FallbackContext {
            status,
            writes: values.iter().map(|value| HeaderWrite::Append("content-type", value)).collect(),
        });
        let method = "GET";
        let condition = None;
        let call = request(method, "/hello.txt", condition);

        to is_the_media_type_of_the_file { have_status(200), have_header("content-type", Some("text/x-app")) }

        when it_sets_none {
            let values: &'static [&'static [u8]] = &[];
            to leaves_the_media_type_of_the_name_of_the_file { have_status(200), have_header("content-type", Some("text/plain")) }
        }
        when it_is_not_a_media_type {
            let values: &'static [&'static [u8]] = &[b"not a media type"];
            to leaves_the_media_type_of_the_name_of_the_file { have_status(200), have_header("content-type", Some("text/plain")) }
        }
        when it_has_a_character_outside_ascii {
            let values: &'static [&'static [u8]] = &[b"text/x-app; a=\"\xc3\xa9\""];
            to leaves_the_media_type_of_the_name_of_the_file { have_status(200), have_header("content-type", Some("text/plain")) }
        }
        when it_is_not_utf8 {
            let values: &'static [&'static [u8]] = &[b"\xff"];
            to leaves_the_media_type_of_the_name_of_the_file { have_status(200), have_header("content-type", Some("text/plain")) }
        }
        when it_has_repeated_values_whose_last_is_a_media_type {
            let values: &'static [&'static [u8]] = &[b"text/x-other", b"text/x-app"];
            to is_the_last_media_type { have_status(200), have_header("content-type", Some("text/x-app")) }
        }
        when it_has_repeated_values_whose_last_is_not_a_media_type {
            let values: &'static [&'static [u8]] = &[b"text/x-app", b"not a media type"];
            to leaves_the_media_type_of_the_name_of_the_file { have_status(200), have_header("content-type", Some("text/plain")) }
        }

        when the_method_is_head {
            let method = "HEAD";
            to is_the_media_type_of_the_file { have_status(200), have_header("content-type", Some("text/x-app")) }
            when it_is_not_a_media_type {
                let values: &'static [&'static [u8]] = &[b"not a media type"];
                to leaves_the_media_type_of_the_name_of_the_file { have_status(200), have_header("content-type", Some("text/plain")) }
            }
        }
        when a_range_is_requested {
            let condition = Some(("range", "bytes=1-2"));
            to is_the_media_type_of_the_part { have_status(206), have_header("content-type", Some("text/x-app")) }
            when it_is_not_a_media_type {
                let values: &'static [&'static [u8]] = &[b"not a media type"];
                to leaves_the_media_type_of_the_name_of_the_file { have_status(206), have_header("content-type", Some("text/plain")) }
            }
        }
        when the_copy_of_the_client_is_current {
            let condition = Some(("if-none-match", "*"));
            to is_the_media_type_of_the_304 { have_status(304), have_header("content-type", Some("text/x-app")) }
            when it_is_not_a_media_type {
                let values: &'static [&'static [u8]] = &[b"not a media type"];
                to leaves_the_media_type_of_the_name_of_the_file { have_status(304), have_header("content-type", Some("text/plain")) }
            }
        }
        when the_context_sets_another_success_status {
            let status = Some(StatusCode::CREATED);
            to is_the_media_type_of_the_file { have_status(201), have_header("content-type", Some("text/x-app")) }
            when it_is_not_a_media_type {
                let values: &'static [&'static [u8]] = &[b"not a media type"];
                to leaves_the_media_type_of_the_name_of_the_file { have_status(201), have_header("content-type", Some("text/plain")) }
            }
        }
        when the_context_sets_a_redirection_status {
            let status = Some(StatusCode::FOUND);
            to is_the_media_type_of_the_file { have_status(302), have_header("content-type", Some("text/x-app")) }
            when it_is_not_a_media_type {
                let values: &'static [&'static [u8]] = &[b"not a media type"];
                to leaves_the_media_type_of_the_name_of_the_file { have_status(302), have_header("content-type", Some("text/plain")) }
            }
        }
        when the_context_sets_an_error_status {
            let status = Some(StatusCode::IM_A_TEAPOT);
            to is_the_media_type_of_the_file { have_status(418), have_header("content-type", Some("text/x-app")) }
            when it_is_not_a_media_type {
                let values: &'static [&'static [u8]] = &[b"not a media type"];
                to leaves_the_media_type_of_the_name_of_the_file { have_status(418), have_header("content-type", Some("text/plain")) }
            }
        }
        // A value that is not a media type is not opened under this status:
        // its outcome does not depend on the status, as the statuses above
        // show.
        when the_context_sets_a_server_error_status {
            let status = Some(StatusCode::NOT_IMPLEMENTED);
            to is_the_media_type_of_the_file { have_status(501), have_header("content-type", Some("text/x-app")) }
        }
    }
}

lets_expect! {
    expect(support::runtime::run(move || response_to(site, route, call))) as a_found_file_whose_context_set_a_status {
        let site = vec![SiteEntry::Dated("hello.txt", "world!", the_date())];
        let status = StatusCode::IM_A_TEAPOT;
        let route = FileRoute::FallbackWithContext(FallbackContext::setting(status));
        let method = "GET";
        let condition = None;
        let call = request(method, "/hello.txt", condition);

        to is_served_whole_with_that_status { have_status(418), have_body("world!"), have_header("content-range", None) }
        when the_method_is_head {
            let method = "HEAD";
            to answers_with_that_status { have_status(418) }
        }
        when a_range_is_requested {
            let condition = Some(("range", "bytes=1-2"));
            to is_served_whole_without_a_part { have_status(418), have_body("world!"), have_header("content-range", None) }
        }
        when the_range_has_a_character_outside_ascii {
            let condition = Some(("range", "bytes=1-2\u{a0}"));
            to is_served_whole_with_that_status { have_status(418), have_body("world!"), have_header("content-range", None) }
        }
        when the_copy_of_the_client_is_current {
            let condition = Some(("if-none-match", "*"));
            to is_served_whole_with_that_status { have_status(418), have_body("world!") }
        }
        when a_precondition_fails {
            let condition = Some(("if-match", "\"other\""));
            to is_served_whole_with_that_status { have_status(418), have_body("world!") }
        }
        when the_copy_of_the_client_is_as_recent_as_the_file {
            let condition = Some(("if-modified-since", "Sun, 06 Nov 1994 08:49:37 GMT"));
            to is_served_whole_with_that_status { have_status(418), have_body("world!") }
        }
        when the_file_was_modified_after_the_date_of_a_precondition {
            let condition = Some(("if-unmodified-since", "Sun, 06 Nov 1994 08:49:36 GMT"));
            to is_served_whole_with_that_status { have_status(418), have_body("world!") }
        }

        when the_status_is_200 {
            let status = StatusCode::OK;
            to is_served_whole_with_that_status { have_status(200), have_body("world!"), have_header("content-range", None) }
            when a_range_is_requested {
                let condition = Some(("range", "bytes=1-2"));
                to is_served_as_the_part { have_status(206), have_body("or"), have_header("content-range", Some("bytes 1-2/6")) }
            }
            when the_copy_of_the_client_is_current {
                let condition = Some(("if-none-match", "*"));
                to answers_304_without_content { have_status(304), have_body("") }
            }
            when a_precondition_fails {
                let condition = Some(("if-match", "\"other\""));
                to answers_412 { have_status(412) }
            }
            when the_copy_of_the_client_is_as_recent_as_the_file {
                let condition = Some(("if-modified-since", "Sun, 06 Nov 1994 08:49:37 GMT"));
                to answers_304_without_content { have_status(304), have_body("") }
            }
            when the_file_was_modified_after_the_date_of_a_precondition {
                let condition = Some(("if-unmodified-since", "Sun, 06 Nov 1994 08:49:36 GMT"));
                to answers_412 { have_status(412) }
            }
        }
        when the_status_is_another_success {
            let status = StatusCode::CREATED;
            to is_served_whole_with_that_status { have_status(201), have_body("world!") }
            when a_range_is_requested {
                let condition = Some(("range", "bytes=1-2"));
                to is_served_whole_without_a_part { have_status(201), have_body("world!"), have_header("content-range", None) }
            }
            when the_copy_of_the_client_is_current {
                let condition = Some(("if-none-match", "*"));
                to answers_304_without_content { have_status(304), have_body("") }
            }
            when a_precondition_fails {
                let condition = Some(("if-match", "\"other\""));
                to answers_412 { have_status(412) }
            }
            when the_copy_of_the_client_is_as_recent_as_the_file {
                let condition = Some(("if-modified-since", "Sun, 06 Nov 1994 08:49:37 GMT"));
                to answers_304_without_content { have_status(304), have_body("") }
            }
            when the_file_was_modified_after_the_date_of_a_precondition {
                let condition = Some(("if-unmodified-since", "Sun, 06 Nov 1994 08:49:36 GMT"));
                to answers_412 { have_status(412) }
            }
        }
        when the_status_is_a_redirection {
            let status = StatusCode::FOUND;
            to is_served_whole_with_that_status { have_status(302), have_body("world!") }
            when a_range_is_requested {
                let condition = Some(("range", "bytes=1-2"));
                to answers_with_that_status_without_content { have_status(302), have_body(""), have_header("content-range", None) }
            }
            when the_copy_of_the_client_is_current {
                let condition = Some(("if-none-match", "*"));
                to answers_with_that_status_without_content { have_status(302), have_body("") }
            }
            when a_precondition_fails {
                let condition = Some(("if-match", "\"other\""));
                to answers_with_that_status_without_content { have_status(302), have_body("") }
            }
            when the_copy_of_the_client_is_as_recent_as_the_file {
                let condition = Some(("if-modified-since", "Sun, 06 Nov 1994 08:49:37 GMT"));
                to answers_with_that_status_without_content { have_status(302), have_body("") }
            }
            when the_file_was_modified_after_the_date_of_a_precondition {
                let condition = Some(("if-unmodified-since", "Sun, 06 Nov 1994 08:49:36 GMT"));
                to answers_with_that_status_without_content { have_status(302), have_body("") }
            }
        }
        when the_status_is_304 {
            let status = StatusCode::NOT_MODIFIED;
            to answers_304_without_content { have_status(304), have_body("") }
        }
    }
}

lets_expect! {
    expect(support::runtime::run(move || response_to(site, route, call))) as the_vary_of_a_response_of_a_negotiated_file {
        let site = vec![
            SiteEntry::File("app.js", "console.log('plain');"),
            SiteEntry::File("app.js.br", "br-bytes"),
            SiteEntry::File("assets/app.js", "console.log('plain');"),
            SiteEntry::File("assets/app.js.br", "br-bytes"),
        ];
        let route = FileRoute::FallbackWithContext(FallbackContext::default());
        let method = "GET";
        let target = "/app.js";
        let condition = None;
        let call = request(method, target, [("accept-encoding", "br")].into_iter().chain(condition));
        to names_accept_encoding_on_a_200 { have_field_names("vary", &["accept-encoding"]) }
        when the_method_is_head {
            let method = "HEAD";
            to names_accept_encoding_on_the_head_of_a_200 { have_field_names("vary", &["accept-encoding"]) }
        }
        when a_range_is_served {
            let condition = Some(("range", "bytes=0-1"));
            to names_accept_encoding_on_a_206 { have_field_names("vary", &["accept-encoding"]) }
        }
        when the_copy_of_the_client_is_current {
            let condition = Some(("if-none-match", "*"));
            to names_accept_encoding_on_a_304 { have_field_names("vary", &["accept-encoding"]) }
            when the_service_is_the_package_scope {
                let route = FileRoute::Package;
                let target = "/assets/app.js";
                to names_accept_encoding_on_its_304 { have_field_names("vary", &["accept-encoding"]) }
            }
        }
        // The package scope has no context, so the statuses below never reach it.
        when the_context_of_the_fallback_sets_a_status_without_content {
            let route = FileRoute::FallbackWithContext(FallbackContext::setting(StatusCode::NO_CONTENT));
            to names_accept_encoding_on_a_204 { have_field_names("vary", &["accept-encoding"]) }
        }
        when the_context_of_the_fallback_sets_a_redirection {
            let route = FileRoute::FallbackWithContext(FallbackContext::setting(StatusCode::FOUND));
            to names_accept_encoding_on_the_redirection { have_field_names("vary", &["accept-encoding"]) }
            when the_request_has_a_condition {
                let condition = Some(("if-none-match", "*"));
                to names_accept_encoding_on_the_redirection_without_content { have_field_names("vary", &["accept-encoding"]) }
            }
        }
    }
}

lets_expect! {
    expect(support::runtime::run(move || response_to(site, route, call))) as the_vary_of_a_refusal_of_a_negotiated_file {
        let site = vec![
            SiteEntry::File("app.js", "console.log('plain');"),
            SiteEntry::File("app.js.br", "br-bytes"),
            SiteEntry::File("assets/app.js", "console.log('plain');"),
            SiteEntry::File("assets/app.js.br", "br-bytes"),
        ];
        let route = FileRoute::FallbackWithContext(FallbackContext::default());
        let target = "/app.js";
        let encodings = "br";
        let condition = Some(("if-match", "\"not-current\""));
        let call = request("GET", target, [("accept-encoding", encodings)].into_iter().chain(condition));
        to names_accept_encoding_on_a_412 { have_field_names("vary", &["accept-encoding"]) }
        when the_range_is_unsatisfiable {
            let condition = Some(("range", "bytes=999-"));
            to names_accept_encoding_on_a_416 { have_field_names("vary", &["accept-encoding"]) }
        }
        when the_range_has_a_character_outside_ascii {
            let condition = Some(("range", "bytes=1-2\u{a0}"));
            to names_accept_encoding_on_a_416 { have_field_names("vary", &["accept-encoding"]) }
            when the_service_is_the_package_scope {
                let route = FileRoute::Package;
                let target = "/assets/app.js";
                to names_accept_encoding_on_its_416 { have_field_names("vary", &["accept-encoding"]) }
            }
        }
        when the_request_accepts_no_coding {
            let encodings = "identity;q=0,*;q=0";
            let condition = None;
            to names_accept_encoding_on_a_406 { have_field_names("vary", &["accept-encoding"]) }
            when the_service_is_the_package_scope {
                let route = FileRoute::Package;
                let target = "/assets/app.js";
                to names_accept_encoding_on_its_406 { have_field_names("vary", &["accept-encoding"]) }
            }
        }
    }
}

lets_expect! {
    expect(support::runtime::run(move || response_to(site, route, call))) as the_file_conditional_response {
        let site = vec![SiteEntry::File("hello.txt", "world!")];
        let route = FileRoute::FallbackWithContext(FallbackContext::default());
        let method = "GET";
        let lines = Vec::new();
        let call = request(method, "/hello.txt", lines);
        to serves_the_full_file { have_status(200), have_body("world!") }
        when a_partial_range_is_requested {
            let lines = vec![("range", "bytes=1-2")];
            to serves_the_slice { have_status(206), have_body("or"), have_header("content-range", Some("bytes 1-2/6")) }
            when the_method_is_head {
                let method = "HEAD";
                to ignores_range { have_status(200), have_header("content-range", None) }
            }
            when if_range_does_not_match {
                let lines = vec![("range", "bytes=1-2"), ("if-range", "\"not-current\"")];
                to serves_the_full_representation { have_status(200), have_body("world!"), have_header("content-range", None) }
            }
        }
        when range_has_no_members {
            let lines = vec![("range", "bytes=")];
            to is_not_satisfiable { have_status(416), have_body("") }
        }
        when if_match_fails_and_range_is_unsatisfiable {
            let lines = vec![("if-match", "\"not-current\""), ("range", "bytes=99-100")];
            to evaluates_the_precondition_first { have_status(412), have_header("content-range", None) }
        }
        when if_none_match_matches_and_range_is_unsatisfiable {
            let lines = vec![("if-none-match", "*"), ("range", "bytes=99-100")];
            to evaluates_the_precondition_first { have_status(304), have_header("content-range", None) }
        }
    }
}

lets_expect! {
    expect(support::runtime::run(move || response_to(site, route, call))) as the_conditions_and_the_range_that_the_adapter_evaluates {
        let site = vec![
            SiteEntry::Dated("hello.txt", "world!", the_date()),
            SiteEntry::File("empty.txt", ""),
            // Modified half a second after the date of `hello.txt`, which is
            // also the date of its `Last-Modified`.
            SiteEntry::Dated("fraction.txt", "world!", the_date() + Duration::from_millis(500)),
            SiteEntry::File("app.js", "console.log('plain');"),
            SiteEntry::File("app.js.br", "br-bytes"),
        ];
        let route = FileRoute::FallbackWithContext(FallbackContext::default());
        let target = "/hello.txt";
        let lines = Vec::new();
        let call = request("GET", target, lines);
        to serves_the_file { have_status(200), have_body("world!") }
        when a_repeated_if_modified_since {
            let lines = vec![("if-modified-since", "Mon, 07 Nov 1994 08:49:37 GMT"), ("if-modified-since", "Sat, 05 Nov 1994 08:49:37 GMT")];
            to serves_the_file { have_status(200), have_body("world!") }
        }
        when a_repeated_if_unmodified_since {
            let lines = vec![("if-unmodified-since", "Sat, 05 Nov 1994 08:49:37 GMT"), ("if-unmodified-since", "Mon, 07 Nov 1994 08:49:37 GMT")];
            to serves_the_file { have_status(200), have_body("world!") }
        }
        when an_empty_file_with_a_suffix_range {
            let target = "/empty.txt";
            let lines = vec![("range", "bytes=-5")];
            to serves_the_empty_representation { have_status(200), have_body(""), have_header("content-range", None) }
        }
        when an_empty_file_with_a_range_from_its_first_byte {
            let target = "/empty.txt";
            let lines = vec![("range", "bytes=0-")];
            to is_not_satisfiable_with_the_length_zero { have_status(416), have_body(""), have_header("content-range", Some("bytes */0")) }
        }
        when a_range_from_past_the_end_of_the_precompressed_file_that_is_selected {
            let target = "/app.js";
            let lines = vec![("accept-encoding", "br"), ("range", "bytes=9-")];
            to is_not_satisfiable_with_the_length_of_that_file { have_status(416), have_body(""), have_header("content-range", Some("bytes */8")) }
        }
        when a_range_with_a_character_outside_ascii {
            let lines = vec![("range", "bytes=1-2\u{a0}")];
            to is_not_satisfiable { have_status(416), have_header("content-range", Some("bytes */6")) }
        }
        when the_copy_of_the_client_is_current {
            let lines = vec![("if-none-match", "*")];
            to answers_304_without_a_content_disposition { have_status(304), have_header("content-disposition", None) }
        }
        when a_file_modified_within_the_second_of_its_last_modified {
            let target = "/fraction.txt";
            let lines = vec![("if-modified-since", "Sun, 06 Nov 1994 08:49:37 GMT")];
            to answers_304 { have_status(304), have_body("") }
            when the_date_is_a_second_earlier {
                let lines = vec![("if-modified-since", "Sun, 06 Nov 1994 08:49:36 GMT")];
                to serves_the_file { have_status(200), have_body("world!") }
            }
        }
    }
}

#[cfg(test)]
mod conditional_fields {
    use super::*;
    use lets_expect::lets_expect;
    lets_expect! {
        expect(support::runtime::run(move || response_to(site, route, call))) as unknown_range_unit {
            let site = vec![SiteEntry::File("plain.txt", "world!")];
            let route = FileRoute::Fallback;
            let call = Call::get("/plain.txt").header("range", "pages=0-1");
            to ignore_it { have_status(200), have_body("world!"), have_header("content-range", None) }
        }
        expect(support::runtime::run(move || response_with_the_current_etag_in(site, route, call, validator))) as repeated_validator {
            let site = vec![SiteEntry::File("plain.txt", "world!")];
            let route = FileRoute::Fallback;
            let validator = "if-match";
            let call = Call::get("/plain.txt").header(validator, "\"unmatched\"");
            to accepts_a_matching_if_match_member_on_the_second_line { have_status(200), have_body("world!"), have_header("content-range", None) }
            when the_condition_is_if_none_match {
                let validator = "if-none-match";
                to recognizes_a_matching_member_on_the_second_line { have_status(304), have_body(""), have_header("content-range", None) }
            }
        }
    }
}

lets_expect::lets_expect! {
    expect(support::runtime::run(move || response_to(site, route, call))) as the_full_cover_file_range {
        let site = vec![SiteEntry::File("boundary.txt", "world!")];
        let route = FileRoute::Fallback;
        let call = Call::get("/boundary.txt").header("range", "bytes=0-5");
        // The ETag holds the inode of the file and its time of modification
        // is the one that the write gave it, so neither validator has a
        // value of the case.
        to keeps_partial_response_semantics {
            have_status(206), have_body("world!"), have_header("content-range", Some("bytes 0-5/6")),
            have(head.values("etag").is_empty()) equal(false), have(head.values("last-modified").is_empty()) equal(false)
        }
    }
}
#[cfg(all(test, unix))]
lets_expect::lets_expect! {
    expect(support::runtime::run(move || response_to(site, route, call))) as the_pre_epoch_file_timestamp {
        let site = vec![SiteEntry::Dated("boundary.txt", "world!", UNIX_EPOCH - Duration::from_secs(10))];
        let route = FileRoute::Fallback;
        let call = Call::get("/boundary.txt");
        to serves_the_file_without_validators {
            have_status(200), have_body("world!"), have_header("content-range", None),
            have_header("etag", None), have_header("last-modified", None)
        }
    }
}

#[cfg(test)]
mod date_ranges {
    use super::*;

    lets_expect! {
        expect(support::runtime::run(move || response_to(site, route, call))) as the_date_conditioned_file_range {
            let site = vec![SiteEntry::Dated("dated.txt", "world!", the_date())];
            let route = FileRoute::Fallback;
            let condition = "Sun, 06 Nov 1994 08:49:37 GMT";
            let call = Call::get("/dated.txt").header("range", "bytes=1-2").header("if-range", condition);
            to serves_the_requested_bytes {
                have_status(206), have_body("or"), have_header("content-range", Some("bytes 1-2/6")),
                have_header("last-modified", Some("Sun, 06 Nov 1994 08:49:37 GMT"))
            }
            when the_condition_date_is_earlier {
                let condition = "Sun, 06 Nov 1994 08:49:36 GMT";
                to serves_the_complete_representation {
                    have_status(200), have_body("world!"), have_header("content-range", None),
                    have_header("last-modified", Some("Sun, 06 Nov 1994 08:49:37 GMT"))
                }
            }
            when the_condition_date_is_later {
                let condition = "Sun, 06 Nov 1994 08:49:38 GMT";
                to serves_the_complete_representation {
                    have_status(200), have_body("world!"), have_header("content-range", None),
                    have_header("last-modified", Some("Sun, 06 Nov 1994 08:49:37 GMT"))
                }
            }
        }
    }
}

lets_expect! {
    expect(support::runtime::run(move || response_to(site, route, call))) as file_context_on_negotiation_failure {
        let site = vec![SiteEntry::File("hello.txt", "world!")];
        let status: Option<StatusCode> = None;
        let route = FileRoute::FallbackWithContext(FallbackContext { status, writes: COOKIES_AND_A_FIELD.to_vec() });
        let method = "GET";
        let call = request(method, "/hello.txt", [("accept-encoding", "identity;q=0,*;q=0")]);
        to preserves_the_context_headers_on_get {
            have_status(406), have_body(""),
            have_header("x-context", Some("yes")), have_field_names("vary", &["accept-encoding"]),
            have_header_lines("set-cookie", &["session=one; HttpOnly", "csrf=two; SameSite=Lax"])
        }
        when the_method_is_head {
            let method = "HEAD";
            to preserves_the_context_headers_on_head {
                have_status(406), have_body(""),
                have_header("x-context", Some("yes")), have_field_names("vary", &["accept-encoding"]),
                have_header_lines("set-cookie", &["session=one; HttpOnly", "csrf=two; SameSite=Lax"])
            }
        }
        // HEAD is not opened here: the method reads neither the refusal nor its status.
        when the_context_sets_a_status {
            let status = Some(StatusCode::IM_A_TEAPOT);
            to keeps_the_406 { have_status(406), have_body(""), have_field_names("vary", &["accept-encoding"]) }
        }
    }
}

lets_expect! {
    expect(support::runtime::run(move || response_to(site, route, call))) as the_fields_that_the_context_sets_for_a_found_file {
        let site = vec![SiteEntry::Dated("dated.txt", "world!", the_date())];
        let vary: &'static [u8] = b"Accept-Encoding";
        let route = FileRoute::FallbackWithContext(FallbackContext::writing(&[
            HeaderWrite::Insert("content-language", b"de"),
            HeaderWrite::Insert("vary", vary),
        ]));
        let lines = Vec::new();
        let call = request("GET", "/dated.txt", lines);

        to are_sent_with_the_file {
            have_status(200), have_body("world!"), have_header("content-language", Some("de")), have_header_members("vary", &["Accept-Encoding"])
        }

        when the_context_names_another_field_in_vary {
            let vary: &'static [u8] = b"Origin";
            to are_sent_with_the_file_before_accept_encoding {
                have_status(200), have_body("world!"), have_header("content-language", Some("de")),
                have_header_members("vary", &["Origin", "Accept-Encoding"]), have_field_names("vary", &["Origin", "Accept-Encoding"])
            }
        }

        when a_range_is_served {
            let lines = vec![("range", "bytes=1-2")];
            to are_sent_with_the_part {
                have_status(206), have_header("content-language", Some("de")), have_header_members("vary", &["Accept-Encoding"])
            }

            when the_if_range_of_the_request_is_the_date_of_the_file {
                let lines = vec![("range", "bytes=1-2"), ("if-range", "Sun, 06 Nov 1994 08:49:37 GMT")];
                to are_sent_with_the_part_without_the_language {
                    have_status(206), have_header("content-language", None), have_header_members("vary", &["Accept-Encoding"])
                }
            }

            when the_if_range_of_the_request_is_another_date {
                let lines = vec![("range", "bytes=1-2"), ("if-range", "Sun, 06 Nov 1994 08:49:36 GMT")];
                to are_sent_with_the_file {
                    have_status(200), have_body("world!"), have_header("content-language", Some("de")), have_header_members("vary", &["Accept-Encoding"])
                }
            }
        }

        when the_copy_of_the_client_is_current {
            let lines = vec![("if-none-match", "*")];
            to are_sent_with_the_304_without_the_language {
                have_status(304), have_header("content-language", None), have_header_members("vary", &["Accept-Encoding"])
            }
        }

        when a_precondition_of_the_request_fails {
            let lines = vec![("if-match", "\"other\"")];
            to name_accept_encoding_once_in_the_412_without_the_language {
                have_status(412), have_header("content-language", None), have_header_members("vary", &["Accept-Encoding"])
            }
        }

        when the_request_accepts_no_coding_of_the_file {
            let lines = vec![("accept-encoding", "identity;q=0,*;q=0")];
            to name_accept_encoding_once_in_the_406_without_the_language {
                have_status(406), have_header("content-language", None), have_header_members("vary", &["Accept-Encoding"])
            }
        }
    }
}

// A GET request for a file of the site or of the package directory is served
// the file that its path names, and no other file.
lets_expect! {
    expect(support::runtime::run(move || response_to(site, route, call))) as the_named_file_request {
        // Files named by the names that the rule for path components accepts
        // or refuses, and by the names that a wrong reading of a request
        // path would give.
        let site = vec![
            SiteEntry::File("plain.txt", "FILE plain"),
            SiteEntry::File(".well-known/x", "FILE well-known at the root"),
            SiteEntry::File("a/.well-known/x", "FILE well-known below the root"),
            SiteEntry::File("a\u{1b}b.txt", "FILE escape"),
            SiteEntry::File("a\u{7f}b.txt", "FILE delete"),
            SiteEntry::File("a\u{85}b.txt", "FILE next line"),
            SiteEntry::File("%2e%2e/plain.txt", "FILE below the directory named %2e%2e"),
            SiteEntry::File("caf\u{e9}/plain.txt", "FILE below the directory whose name ends in U+00E9"),
            SiteEntry::File("caf\u{fffd}/plain.txt", "FILE below the directory whose name ends in U+FFFD"),
            SiteEntry::File("caf%E9/plain.txt", "FILE below the directory named caf%E9"),
            SiteEntry::File("assets/plain.txt", "FILE package plain"),
            SiteEntry::File("assets/.well-known/x", "FILE package well-known"),
            SiteEntry::File("assets/a\u{1b}b.txt", "FILE package escape"),
            SiteEntry::File("assets/caf\u{e9}/plain.txt", "FILE package below the directory whose name ends in U+00E9"),
            SiteEntry::File("assets/caf\u{fffd}/plain.txt", "FILE package below the directory whose name ends in U+FFFD"),
            SiteEntry::File("assets/caf%E9/plain.txt", "FILE package below the directory named caf%E9"),
        ];
        let route = FileRoute::Fallback;
        let target = "/plain.txt";
        let call = Call::get(target);
        let content = "FILE plain";
        to serves_the_file { have_status(200), have_body(content) }
        when the_well_known_directory_is_the_first_segment {
            let target = "/.well-known/x";
            let content = "FILE well-known at the root";
            to serves_the_file { have_status(200), have_body(content) }
        }
        when a_segment_is_percent_encoded_twice {
            let target = "/%252e%252e/plain.txt";
            let content = "FILE below the directory named %2e%2e";
            to serves_the_file_whose_directory_has_the_name_decoded_once { have_status(200), have_body(content) }
        }
        when the_well_known_directory_is_below_the_first_segment {
            let target = "/a/.well-known/x";
            let content = "FILE well-known below the root";
            to hides_the_file { have_status(404), contain("Not Found Shell"), omit(content) }
        }
        when the_name_holds_a_c0_control_character {
            let target = "/a%1Bb.txt";
            let content = "FILE escape";
            to hides_the_file { have_status(404), contain("Not Found Shell"), omit(content) }
        }
        when the_name_holds_the_delete_character {
            let target = "/a%7Fb.txt";
            let content = "FILE delete";
            to hides_the_file { have_status(404), contain("Not Found Shell"), omit(content) }
        }
        when the_name_holds_a_c1_control_character {
            let target = "/a%C2%85b.txt";
            let content = "FILE next line";
            to hides_the_file { have_status(404), contain("Not Found Shell"), omit(content) }
        }
        when an_escape_of_the_path_is_not_utf8 {
            let target = "/caf%E9/plain.txt";
            to renders_the_shell_without_a_file { have_status(404), contain("Not Found Shell"), omit("FILE ") }
        }
        when an_escape_of_the_path_is_utf8_beyond_ascii {
            let target = "/caf%C3%A9/plain.txt";
            let content = "FILE below the directory whose name ends in U+00E9";
            to serves_the_file { have_status(200), have_body(content) }
        }
        when the_request_reaches_the_package_service {
            let route = FileRoute::Package;
            let target = "/assets/plain.txt";
            let content = "FILE package plain";
            to serves_the_file { have_status(200), have_body(content) }
            when a_single_dot_segment_comes_before_the_file {
                let target = "/assets/./plain.txt";
                to serves_the_file { have_status(200), have_body(content) }
            }
            when a_parent_segment_leads_to_a_file_of_the_site_root {
                let target = "/assets/../plain.txt";
                to serves_no_file { answered_as(Answered::refusal(404)), omit("FILE ") }
                when the_segment_is_percent_encoded {
                    let target = "/assets/%2e%2e/plain.txt";
                    to serves_no_file { answered_as(Answered::refusal(404)), omit("FILE ") }
                }
            }
            when a_parent_segment_comes_after_a_directory_of_the_package_directory {
                let target = "/assets/caf%C3%A9/../plain.txt";
                to serves_no_file { answered_as(Answered::refusal(404)), omit("FILE ") }
            }
            when the_well_known_directory_is_the_first_segment_of_the_package_directory {
                let target = "/assets/.well-known/x";
                let content = "FILE package well-known";
                to hides_the_file { answered_as(Answered::refusal(404)), omit(content) }
            }
            when the_name_holds_a_c0_control_character {
                let target = "/assets/a%1Bb.txt";
                let content = "FILE package escape";
                to hides_the_file { answered_as(Answered::refusal(404)), omit(content) }
            }
            when an_escape_of_the_path_is_not_utf8 {
                let target = "/assets/caf%E9/plain.txt";
                to serves_no_file { answered_as(Answered::refusal(404)), omit("FILE ") }
            }
            when an_escape_of_the_path_is_utf8_beyond_ascii {
                let target = "/assets/caf%C3%A9/plain.txt";
                let content = "FILE package below the directory whose name ends in U+00E9";
                to serves_the_file { have_status(200), have_body(content) }
            }
        }
    }
}

/// The text of the shell of the fallbacks of [`methods`] and [`lookup`].
const SHELL: &str = "Not Found Shell";

/// The text of the pages of [`methods`] and [`lookup`].
const PAGE: &str = "Page Of The Application";

/// The content of an answer of [`methods`] or [`lookup`].
#[derive(Clone, Debug, PartialEq, Eq)]
enum Content {
    Empty,
    /// A body that holds [`SHELL`].
    Shell,
    /// A body that holds [`PAGE`].
    Page,
    /// Any other body, such as the text of a stored file.
    Text(String),
}

impl Content {
    /// The content of the body `body`.
    fn of(body: Vec<u8>) -> Content {
        let body = String::from_utf8(body).unwrap();
        if body.is_empty() {
            Content::Empty
        } else if body.contains(SHELL) {
            Content::Shell
        } else if body.contains(PAGE) {
            Content::Page
        } else {
            Content::Text(body)
        }
    }

    /// The text `text` of a file.
    fn text(text: &str) -> Content {
        Content::Text(text.to_owned())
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

    /// What a client receives; what the application took of the body of the
    /// request by the time it answered and while its answer was read, `None`
    /// for a request without a body;
    /// whether the shell or the `additional_context` of the fallback ran;
    /// and whether the request reached the file lookup of the fallback.
    #[derive(Clone, Debug, PartialEq, Eq)]
    struct Answer {
        answered: Answered,
        content_type: Option<String>,
        content: Content,
        taken: Option<Taken>,
        application_code_ran: bool,
        lookup: FileLookup,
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
                let lookup = FileLookup::watch(&parent);
                let (answer, taken) = match chunks {
                    Some(chunks) => {
                        let (answer, taken) =
                            support::http::answered_to_a_body(&app, request, chunks).await;
                        (answer, Some(taken))
                    }
                    None => (support::http::answer(&app, request).await, None),
                };
                let answered = Answered::of(&answer.head);
                let content_type = answer.head.field("content-type");
                let content = Content::of(answer.body);
                answers.push((
                    format!("{method} {path}"),
                    Answer {
                        answered,
                        content_type,
                        content,
                        taken,
                        application_code_ran: ran.load(Ordering::SeqCst),
                        lookup: lookup.seen(),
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

    /// What the answers to a request of each method of [`Target::methods`]
    /// with a body within [`LIMIT`] to the path of `target` show of who
    /// answered, and whether each request reached the file lookup of the
    /// fallback, from the application that registers its route for those
    /// methods at `place` as `order` says.
    async fn own_route_answers(
        target: Target,
        place: Place,
        order: Order,
    ) -> Vec<(String, (Answered, FileLookup))> {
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
        .map(|(name, answer)| (name, (answer.answered, answer.lookup)))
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

    /// An answer of the fallback after its file lookup, without a
    /// `Content-Type` and with an empty body, after which neither the shell
    /// nor the `additional_context` of the fallback ran.
    fn answer(answered: Answered, taken: Option<Taken>) -> Answer {
        Answer {
            answered,
            content_type: None,
            content: Content::Empty,
            taken,
            application_code_ran: false,
            lookup: FileLookup::Reached,
        }
    }

    /// [`answer`] given before the file lookup.
    fn answer_before_the_lookup(answered: Answered, taken: Option<Taken>) -> Answer {
        Answer {
            lookup: FileLookup::NotReached,
            ..answer(answered, taken)
        }
    }

    /// That what each named answer of a subject shows of who answered, its
    /// `Content-Type`, its content and whether its request reached the file
    /// lookup of the fallback equal `answered`, `content_type`, `content` and
    /// `lookup`, naming those that differ.
    fn each_response(
        answered: Answered,
        content_type: &str,
        content: Content,
        lookup: FileLookup,
    ) -> impl Fn(&Vec<(String, Answer)>) -> lets_expect::AssertionResult {
        let expected = (answered, Some(content_type.to_owned()), content, lookup);
        move |all| {
            let seen = all
                .iter()
                .map(|(name, answer)| {
                    let response = (
                        answer.answered.clone(),
                        answer.content_type.clone(),
                        answer.content.clone(),
                        answer.lookup,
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
            to is_an_empty_404_after_the_body_is_read { each_equal(answer(Answered::refusal(404), Some(Taken::whole(2)))) }
            when the_request_has_no_body {
                let body = RequestBody::None;
                to is_an_empty_404 { each_equal(answer(Answered::refusal(404), None)) }
            }
            when the_body_exceeds_the_payload_limit {
                let body = RequestBody::BeyondTheLimit;
                to is_an_empty_404_that_leaves_the_rest_of_the_body { each_equal(answer(Answered::refusal(404), Some(Taken::left_after(5)))) }
            }
            when the_request_carries_the_connection {
                let body = RequestBody::WithinTheLimitWithTheUpgradeFlag;
                to is_an_empty_404_without_reading_the_body { each_equal(answer(Answered::refusal(404), Some(Taken::NOTHING))) }
            }
            when the_application_state_has_no_leptos_options {
                let state = State::WithoutLeptosOptions;
                to is_an_empty_500_after_the_body_is_read { each_equal(answer_before_the_lookup(Answered::refusal(500), Some(Taken::whole(2)))) }
                when the_path_is_a_file {
                    let target = Target::AFile;
                    to is_an_empty_500_after_the_body_is_read { each_equal(answer_before_the_lookup(Answered::refusal(500), Some(Taken::whole(2)))) }
                }
            }
            when the_path_is_a_file {
                let target = Target::AFile;
                to is_a_405_that_allows_get_and_head_after_the_body_is_read { each_equal(answer(Answered::refused_method("GET, HEAD"), Some(Taken::whole(2)))) }
                when the_request_has_no_body {
                    let body = RequestBody::None;
                    to is_a_405_that_allows_get_and_head { each_equal(answer(Answered::refused_method("GET, HEAD"), None)) }
                }
                when the_body_exceeds_the_payload_limit {
                    let body = RequestBody::BeyondTheLimit;
                    to is_a_405_that_leaves_the_rest_of_the_body { each_equal(answer(Answered::refused_method("GET, HEAD"), Some(Taken::left_after(5)))) }
                }
                when the_request_carries_the_connection {
                    let body = RequestBody::WithinTheLimitWithTheUpgradeFlag;
                    to is_a_405_that_allows_get_and_head_without_reading_the_body { each_equal(answer(Answered::refused_method("GET, HEAD"), Some(Taken::NOTHING))) }
                }
            }
            when the_path_matches_the_template_of_a_page {
                let target = Target::APage;
                to is_a_405_that_allows_the_methods_of_the_page_after_the_body_is_read { each_equal(answer(Answered::refused_method("GET, HEAD"), Some(Taken::whole(2)))) }
                when the_request_has_no_body {
                    let body = RequestBody::None;
                    to is_a_405_that_allows_the_methods_of_the_page { each_equal(answer(Answered::refused_method("GET, HEAD"), None)) }
                }
                when the_body_exceeds_the_payload_limit {
                    let body = RequestBody::BeyondTheLimit;
                    to is_a_405_that_leaves_the_rest_of_the_body { each_equal(answer(Answered::refused_method("GET, HEAD"), Some(Taken::left_after(5)))) }
                }
            }
            when the_path_matches_a_template_with_a_parameter {
                let target = Target::AParameterTemplate;
                to is_a_405_that_allows_the_methods_of_the_page { each_equal(answer(Answered::refused_method("POST"), Some(Taken::whole(2)))) }
            }
            when the_path_matches_a_template_with_a_tail_match {
                let target = Target::ATailTemplate;
                to is_a_405_that_allows_the_methods_of_the_page { each_equal(answer(Answered::refused_method("GET, HEAD, POST"), Some(Taken::whole(2)))) }
            }
            when the_path_matches_the_templates_of_two_pages {
                let target = Target::TwoTemplates;
                to is_a_405_that_allows_the_methods_of_both_each_once { each_equal(answer(Answered::refused_method("POST, GET, HEAD"), Some(Taken::whole(2)))) }
            }
            when the_path_matches_the_templates_of_two_pages_that_do_not_list_get {
                let target = Target::TwoTemplatesWithoutGet;
                to is_a_405_that_allows_the_methods_of_both { each_equal(answer(Answered::refused_method("POST, PUT"), Some(Taken::whole(2)))) }
            }
            when the_path_is_a_file_whose_codings_the_request_refuses {
                let target = Target::AFileWhoseCodingsTheRequestRefuses;
                to is_a_405_that_allows_get_and_head { each_equal(answer(Answered::refused_method("GET, HEAD"), Some(Taken::whole(2)))) }
            }
            when the_path_is_a_file_at_the_template_of_a_page {
                let target = Target::AFileAtATemplate;
                to is_a_405_that_allows_get_and_head_and_then_the_methods_of_the_page { each_equal(answer(Answered::refused_method("GET, HEAD, POST"), Some(Taken::whole(2)))) }
                when the_page_lists_get {
                    let target = Target::AFileAtATemplateOfGet;
                    to is_a_405_that_allows_each_method_once { each_equal(answer(Answered::refused_method("GET, HEAD, POST"), Some(Taken::whole(2)))) }
                }
                when the_file_is_at_the_templates_of_two_pages {
                    let target = Target::AFileAtTwoTemplatesWithoutGet;
                    to is_a_405_that_allows_get_and_head_and_then_the_methods_of_both { each_equal(answer(Answered::refused_method("GET, HEAD, POST, PUT"), Some(Taken::whole(2)))) }
                }
            }
            when the_path_matches_the_template_of_a_page_of_each_mode {
                let target = Target::APageOfEachMode;
                to is_a_405_that_allows_the_methods_of_the_page { each_equal(answer(Answered::refused_method("GET, HEAD"), Some(Taken::whole(2)))) }
            }
            when the_path_is_that_of_a_route_that_the_application_registers_with_render_app_async {
                let target = Target::AnApplicationRoute;
                to is_an_empty_404_after_the_body_is_read { each_equal(answer(Answered::refusal(404), Some(Taken::whole(2)))) }
            }
            when the_path_is_the_file_of_a_published_page {
                let target = Target::APublishedPage;
                to is_an_empty_404_after_the_body_is_read { each_equal(answer(Answered::refusal(404), Some(Taken::whole(2)))) }
                when the_file_is_at_the_template_of_a_page {
                    let target = Target::APublishedPageAtATemplate;
                    to is_a_405_that_allows_the_methods_of_the_page { each_equal(answer(Answered::refused_method("POST"), Some(Taken::whole(2)))) }
                }
            }
        }
    }

    lets_expect! {
        expect(support::runtime::run(move || own_route_answers(target, place, order))) as the_answer_to_a_method_other_than_get_or_head_for_which_the_application_registers_a_route {
            let target = Target::Nothing;
            let place = Place::TheSamePath;
            let order = Order::BeforeThePages;
            to comes_from_the_route_of_the_application { each_equal((Answered::without_fields(OWN), FileLookup::NotReached)) }
            when the_route_is_registered_after_the_pages {
                let order = Order::AfterThePages;
                to comes_from_the_route_of_the_application { each_equal((Answered::without_fields(OWN), FileLookup::NotReached)) }
            }
            when the_route_is_registered_after_the_fallback {
                let order = Order::AfterTheFallback;
                to comes_from_the_fallback { each_equal((Answered::refusal(404), FileLookup::Reached)) }
            }
            when the_route_is_at_a_tail_match {
                let place = Place::ATail;
                to comes_from_the_route_of_the_application { each_equal((Answered::without_fields(OWN), FileLookup::NotReached)) }
                when the_route_is_registered_after_the_pages {
                    let order = Order::AfterThePages;
                    to comes_from_the_route_of_the_application { each_equal((Answered::without_fields(OWN), FileLookup::NotReached)) }
                }
                when the_route_is_registered_after_the_fallback {
                    let order = Order::AfterTheFallback;
                    to comes_from_the_fallback { each_equal((Answered::refusal(404), FileLookup::Reached)) }
                }
            }
            when the_path_matches_the_template_of_a_page {
                let target = Target::APage;
                to comes_from_the_route_of_the_application { each_equal((Answered::without_fields(OWN), FileLookup::NotReached)) }
                when the_route_is_registered_after_the_pages {
                    let order = Order::AfterThePages;
                    to comes_from_the_route_of_the_application { each_equal((Answered::without_fields(OWN), FileLookup::NotReached)) }
                }
                when the_route_is_registered_after_the_fallback {
                    // The router of ntex keeps the resources of one pattern
                    // together, in the place of the first of them: it tries
                    // this route with the page `/page`, before the fallback
                    // (`Tree::insert_path` of ntex-router 2.3.0).
                    let order = Order::AfterTheFallback;
                    to comes_from_the_route_of_the_application_which_ntex_tries_with_the_page { each_equal((Answered::without_fields(OWN), FileLookup::NotReached)) }
                }
                when the_route_is_at_a_tail_match {
                    let place = Place::ATail;
                    to comes_from_the_route_of_the_application { each_equal((Answered::without_fields(OWN), FileLookup::NotReached)) }
                    when the_route_is_registered_after_the_pages {
                        let order = Order::AfterThePages;
                        to comes_from_the_route_of_the_application { each_equal((Answered::without_fields(OWN), FileLookup::NotReached)) }
                    }
                    when the_route_is_registered_after_the_fallback {
                        let order = Order::AfterTheFallback;
                        to comes_from_the_fallback { each_equal((Answered::refused_method("GET, HEAD"), FileLookup::Reached)) }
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
            to serves_the_file { each_response(Answered::without_fields(200), TEXT_TYPE, Content::Text("world!".to_owned()), FileLookup::Reached) }
            when the_method_is_head {
                let method = "HEAD";
                to answers_as_for_get { each_response(Answered::without_fields(200), TEXT_TYPE, Content::Text("world!".to_owned()), FileLookup::Reached) }
            }
            when the_request_has_a_body {
                let body = RequestBody::WithinTheLimit;
                to serves_the_file { each_response(Answered::without_fields(200), TEXT_TYPE, Content::Text("world!".to_owned()), FileLookup::Reached) }
            }
            when the_file_is_at_the_template_of_a_page_that_does_not_list_get {
                let target = Target::AFileAtATemplate;
                to serves_the_file { each_response(Answered::without_fields(200), TEXT_TYPE, Content::Text("card".to_owned()), FileLookup::Reached) }
                when the_method_is_head {
                    let method = "HEAD";
                    to answers_as_for_get { each_response(Answered::without_fields(200), TEXT_TYPE, Content::Text("card".to_owned()), FileLookup::Reached) }
                }
            }
            when the_file_is_at_the_templates_of_two_pages_that_do_not_list_get {
                let target = Target::AFileAtTwoTemplatesWithoutGet;
                to serves_the_file { each_response(Answered::without_fields(200), TEXT_TYPE, Content::Text("note".to_owned()), FileLookup::Reached) }
                when the_method_is_head {
                    let method = "HEAD";
                    to answers_as_for_get { each_response(Answered::without_fields(200), TEXT_TYPE, Content::Text("note".to_owned()), FileLookup::Reached) }
                }
            }
            when the_file_is_at_the_template_of_a_page_that_lists_get {
                let target = Target::AFileAtATemplateOfGet;
                to comes_from_the_page { each_response(Answered::without_fields(200), HTML_TYPE, Content::Page, FileLookup::NotReached) }
                when the_method_is_head {
                    let method = "HEAD";
                    to answers_as_for_get { each_response(Answered::without_fields(200), HTML_TYPE, Content::Page, FileLookup::NotReached) }
                }
            }
            when the_path_has_no_file {
                let target = Target::Nothing;
                to renders_the_shell_with_404 { each_response(Answered::without_fields(404), HTML_TYPE, Content::Shell, FileLookup::Reached) }
                when the_method_is_head {
                    let method = "HEAD";
                    to answers_as_for_get { each_response(Answered::without_fields(404), HTML_TYPE, Content::Shell, FileLookup::Reached) }
                }
                when the_request_has_a_body {
                    let body = RequestBody::WithinTheLimit;
                    to renders_the_shell_with_404 { each_response(Answered::without_fields(404), HTML_TYPE, Content::Shell, FileLookup::Reached) }
                }
                when the_path_matches_the_template_of_a_page_that_does_not_list_get {
                    let target = Target::AParameterTemplate;
                    to is_a_405_that_allows_the_methods_of_the_page { each_equal(answer(Answered::refused_method("POST"), None)) }
                    when the_method_is_head {
                        let method = "HEAD";
                        to is_a_405_that_allows_the_methods_of_the_page { each_equal(answer(Answered::refused_method("POST"), None)) }
                    }
                }
                when the_path_matches_the_templates_of_two_pages_that_do_not_list_get {
                    let target = Target::TwoTemplatesWithoutGet;
                    to is_a_405_that_allows_the_methods_of_both { each_equal(answer(Answered::refused_method("POST, PUT"), None)) }
                    when the_method_is_head {
                        let method = "HEAD";
                        to is_a_405_that_allows_the_methods_of_both { each_equal(answer(Answered::refused_method("POST, PUT"), None)) }
                    }
                }
                when the_path_matches_the_template_of_a_page_that_lists_get {
                    let target = Target::APage;
                    to comes_from_the_page { each_response(Answered::without_fields(200), HTML_TYPE, Content::Page, FileLookup::NotReached) }
                    when the_method_is_head {
                        let method = "HEAD";
                        to answers_as_for_get { each_response(Answered::without_fields(200), HTML_TYPE, Content::Page, FileLookup::NotReached) }
                    }
                }
            }
        }
    }

    /// The payload limit of server functions of the application of
    /// [`two_posts_on_one_connection`], in bytes.
    const WIRE_LIMIT: usize = 2 * 1024 * 1024;

    /// What the answers to two `POST` requests with a body of
    /// 1 MiB to the path of `target`, the second sent after the answer to the
    /// first, over one HTTP/1.1 connection to the application of the wiring
    /// of the README, which mounts `site_pkg_dir_service` for the directory
    /// `pkg` and `file_and_error_handler`, whose site holds `hello.txt` and
    /// `pkg/app.js`, with a payload
    /// limit of server functions of [`WIRE_LIMIT`]; `Err` of the message of a
    /// run that failed, such as the one of a connection that the server ended
    /// before the second answer. Each shows who answered, beside whether its
    /// request reached the file lookup of the fallback.
    fn two_posts_on_one_connection(target: Target) -> Result<Vec<(Answered, FileLookup)>, String> {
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
                let call = Call::post(path)
                    .header("host", "example.test")
                    .body([vec![b'a'; 1024 * 1024]]);
                let mut answers = Vec::new();
                for _ in 0..2 {
                    let lookup = FileLookup::watch(&parent);
                    peer.send(&wire::request(
                        &call,
                        Version::Http11,
                        Framing::ContentLength,
                    ));
                    let answered = Answered::of(&peer.response(&call).await.head);
                    answers.push((answered, lookup.seen()));
                }
                drop(parent);
                answers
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
            to are_both_404 { equal(Ok(vec![(Answered::refusal(404), FileLookup::Reached), (Answered::refusal(404), FileLookup::Reached)])) }
            when the_path_is_a_file {
                let target = Target::AFile;
                to are_both_405 { equal(Ok(vec![(Answered::refused_method("GET, HEAD"), FileLookup::Reached), (Answered::refused_method("GET, HEAD"), FileLookup::Reached)])) }
            }
            when the_path_matches_the_template_of_a_page {
                let target = Target::APage;
                to are_both_405 { equal(Ok(vec![(Answered::refused_method("GET, HEAD"), FileLookup::Reached), (Answered::refused_method("GET, HEAD"), FileLookup::Reached)])) }
            }
            when the_path_is_a_file_of_the_package_directory {
                let target = Target::AFileOfThePackageDirectory;
                to are_both_405 { equal(Ok(vec![(Answered::refused_method("GET, HEAD"), FileLookup::NotReached), (Answered::refused_method("GET, HEAD"), FileLookup::NotReached)])) }
            }
            when the_path_is_the_package_directory_without_a_trailing_slash {
                let target = Target::ThePackageDirectory;
                to are_both_405 { equal(Ok(vec![(Answered::refused_method("GET, HEAD"), FileLookup::NotReached), (Answered::refused_method("GET, HEAD"), FileLookup::NotReached)])) }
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

/// The answer to `GET` or `HEAD` of a path below the directory.
#[derive(Debug, PartialEq)]
struct FileAnswer {
    /// The path below the directory.
    below: &'static str,
    /// The method of the request.
    method: &'static str,
    /// What the answer shows of who answered.
    answered: Answered,
    /// The size of the body that the response reports.
    size: BodySize,
    /// The body of the answer.
    body: String,
}

/// The answer to a method of [`OTHER_METHODS`] of a path below the
/// directory.
#[derive(Debug, PartialEq)]
struct OtherMethodAnswer {
    /// The path below the directory.
    below: &'static str,
    /// The method of the request.
    method: &'static str,
    /// What the answer shows of who answered.
    answered: Answered,
}

/// The answers of [`package_mount_answers`].
#[derive(Debug)]
struct MountAnswers {
    /// For each path below the directory, the answer to `GET` and to `HEAD`.
    files: Vec<FileAnswer>,
    /// For each path below the directory, the answer to each method of
    /// [`OTHER_METHODS`].
    other_methods: Vec<OtherMethodAnswer>,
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
            let answered = Answered::of_fields(response.status().as_u16(), response.headers());
            let size = response.body().size();
            let body = String::from_utf8(test::read_body(response).await.to_vec()).unwrap();
            if OTHER_METHODS.contains(&method) {
                answers.other_methods.push(OtherMethodAnswer {
                    below,
                    method,
                    answered,
                });
            } else {
                answers.files.push(FileAnswer {
                    below,
                    method,
                    answered,
                    size,
                    body,
                });
            }
        }
    }
    drop(root);
    answers
}

/// The answers to `GET` and `HEAD` of [`package_mount_answers`] that serve
/// the file of the directory that each path below it names, with the size
/// and the body of that file for both methods, and answer the path of the
/// directory itself, with and without a trailing `/`, with the `404`
/// refusal of the package scope.
fn the_files_below_the_package_directory() -> Vec<FileAnswer> {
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
            answers.push(FileAnswer {
                below,
                method: "GET",
                answered: Answered::refusal(404),
                size: BodySize::Empty,
                body: String::new(),
            });
            answers.push(FileAnswer {
                below,
                method: "HEAD",
                answered: Answered::refusal(404),
                size: BodySize::Empty,
                body: String::new(),
            });
        } else {
            let size = BodySize::Sized(body.len() as u64);
            answers.push(FileAnswer {
                below,
                method: "GET",
                answered: Answered::without_fields(200),
                size,
                body: body.to_owned(),
            });
            answers.push(FileAnswer {
                below,
                method: "HEAD",
                answered: Answered::without_fields(200),
                size,
                body: body.to_owned(),
            });
        }
    }
    answers
}

/// The answers to each method of [`OTHER_METHODS`] of
/// [`package_mount_answers`]: for each path below the directory, the `405`
/// refusal that allows `GET` and `HEAD`.
fn a_405_below_the_package_directory() -> Vec<OtherMethodAnswer> {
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
            answers.push(OtherMethodAnswer {
                below,
                method,
                answered: Answered::refused_method("GET, HEAD"),
            });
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
        PAGE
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

    /// What the answer of a route shows of its lookup: who answered, its
    /// `Content-Encoding` and its content, the runs of the context and the
    /// renders of the shell of the route, and the reports of the route with
    /// the path of the served directory written `<dir>`.
    #[derive(Debug, PartialEq)]
    struct Answer {
        answered: Answered,
        content_encoding: Option<String>,
        content: Content,
        context_runs: usize,
        shell_renders: usize,
        reports: Vec<String>,
    }

    /// Gives the mode `0o700` back to its directory or file when dropped.
    struct RestoreMode(PathBuf);
    impl Drop for RestoreMode {
        fn drop(&mut self) {
            let _ = crate::tests::support::mode::set(&self.0, 0o700);
        }
    }

    /// Takes every permission from `path`; the guard gives them back.
    fn without_permissions(path: &Path) -> RestoreMode {
        crate::tests::support::mode::set(path, 0o0).unwrap();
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
                view! { <h1>{SHELL}</h1> }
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
        let answered = Answered::of_fields(response.status().as_u16(), response.headers());
        let content_encoding = field(response.headers(), header::CONTENT_ENCODING);
        let content = Content::of(test::read_body(response).await.to_vec());
        let dir = served.display().to_string();
        let reports = reports
            .notes()
            .iter()
            .map(|line| line.replace(&dir, "<dir>"))
            .collect();
        drop(restore);
        Answer {
            answered,
            content_encoding,
            content,
            context_runs: runs.load(Ordering::SeqCst),
            shell_renders: renders.load(Ordering::SeqCst),
            reports,
        }
    }

    /// The answer `answered` without `Content-Encoding`, without content,
    /// without a run of the context, without the shell and without a report.
    fn bare(answered: Answered) -> Answer {
        Answer {
            answered,
            content_encoding: None,
            content: Content::Empty,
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

    /// The `200` of the stored file whose text is `text`, without
    /// `Content-Encoding`.
    fn file(text: &str) -> Answer {
        Answer {
            content: Content::text(text),
            ..bare(Answered::without_fields(200))
        }
    }

    /// The answer with the file stored in `gzip` whose text is `text`.
    fn gzip(text: &str) -> Answer {
        Answer {
            content_encoding: Some("gzip".to_owned()),
            ..file(text)
        }
    }

    /// The `404` of the shell, rendered once, after one run of the context.
    fn shell() -> Answer {
        Answer {
            content: Content::Shell,
            shell_renders: 1,
            ..in_context(bare(Answered::without_fields(404)))
        }
    }

    /// The `500` refusal with one report that the request for `path` could not be
    /// served from the served directory because of `error`.
    fn unserved(path: &str, error: &str) -> Answer {
        Answer {
            reports: vec![format!(
                "file {path} could not be served from <dir>: {error}"
            )],
            ..bare(Answered::refusal(500))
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
            to serves_the_file { equal(in_context(file("world!"))) }
            when the_method_is_head {
                let method = "HEAD";
                to serves_the_file { equal(in_context(file("world!"))) }
            }
            when the_method_is_post {
                let method = "POST";
                to is_a_405 { equal(bare(Answered::refused_method("GET, HEAD"))) }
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
                    to is_a_404_without_the_shell { equal(bare(Answered::refusal(404))) }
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
                to is_a_406 { equal(in_context(bare(Answered::refusal(406)))) }
            }
            when the_request_accepts_br_and_gzip {
                let storage = Storage::Br(Sibling::Absent);
                to serves_the_gzip_sibling { equal(in_context(gzip("gzip-bytes"))) }
                when the_br_sibling_is_a_directory {
                    let storage = Storage::Br(Sibling::Directory);
                    to serves_the_gzip_sibling { equal(in_context(gzip("gzip-bytes"))) }
                }
                when the_br_sibling_has_no_permissions {
                    let storage = Storage::Br(Sibling::WithoutReadPermission);
                    to is_a_reported_500 { equal(unserved("/app.js", DENIED)) }
                }
                when the_br_sibling_is_a_symlink_to_the_file_of_a_published_page {
                    let storage = Storage::Br(Sibling::LinkToAPage);
                    to serves_the_gzip_sibling { equal(in_context(gzip("gzip-bytes"))) }
                }
                when the_br_sibling_is_a_symlink_to_a_fifo {
                    let storage = Storage::Br(Sibling::LinkToAFifo);
                    to serves_the_gzip_sibling { equal(in_context(gzip("gzip-bytes"))) }
                }
            }
            when the_request_accepts_gzip {
                let storage = Storage::GzipSibling(Gz::LinkToARegularFile, Accepting::Gzip);
                to serves_the_gzip_sibling { equal(in_context(gzip("gzip-bytes"))) }
                when the_gzip_sibling_is_a_hard_link_to_the_file_of_a_published_page {
                    let storage = Storage::GzipSibling(Gz::HardLinkToAPage, Accepting::Gzip);
                    to serves_the_gzip_sibling { equal(in_context(gzip("Published Page"))) }
                }
                when the_gzip_sibling_is_a_symlink_to_the_file_of_a_published_page {
                    let storage = Storage::GzipSibling(Gz::LinkToAPage, Accepting::Gzip);
                    to serves_the_file { equal(in_context(file("world!"))) }
                    when the_file_of_the_page_is_in_another_directory {
                        let storage = Storage::GzipSibling(Gz::LinkToAPageInAnotherDirectory, Accepting::Gzip);
                        to serves_the_file { equal(in_context(file("world!"))) }
                    }
                    when the_symlink_goes_through_a_symlink_to_the_directory_of_the_page {
                        let storage = Storage::GzipSibling(Gz::LinkToAPageThroughALinkedDirectory, Accepting::Gzip);
                        to serves_the_file { equal(in_context(file("world!"))) }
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
                        to is_a_406 { equal(in_context(bare(Answered::refusal(406)))) }
                    }
                    when the_request_accepts_br_and_the_br_sibling_is_a_symlink_to_that_file {
                        let storage = Storage::GzipSibling(Gz::LinkToAPage, Accepting::BrAndGzip);
                        to serves_the_file { equal(in_context(file("world!"))) }
                    }
                }
                when a_page_is_published_at_the_target_of_the_gzip_sibling_after_its_open {
                    let storage = Storage::GzipSibling(
                        Gz::LinkToAFileAtWhoseNameAPageIsPublishedAfterItsOpen,
                        Accepting::Gzip,
                    );
                    to serves_the_file { equal(in_context(file("world!"))) }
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
                    to is_a_404_without_the_shell { equal(bare(Answered::refusal(404))) }
                }
                when the_name_is_in_another_spelling {
                    let storage = Storage::PublishedPage(Naming::AnotherSpelling);
                    to is_a_404_without_the_shell { equal(bare(Answered::refusal(404))) }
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
                to serves_the_file { equal(in_context(file("own"))) }
            }
            when a_page_is_published_at_the_name_after_its_file_is_opened {
                let storage = Storage::PagePublishedAfterTheOpen;
                to renders_the_shell { equal(shell()) }
            }
            when the_path_matches_the_template_of_a_page_that_does_not_list_the_method {
                let page = Page::ForPostAtEachName;
                to serves_the_file { equal(in_context(file("world!"))) }
                when the_method_is_delete {
                    let method = "DELETE";
                    to is_a_405 { equal(bare(Answered::refused_method("GET, HEAD, POST"))) }
                }
                when nothing_is_at_the_name {
                    let storage = Storage::NoEntry;
                    to is_a_405_without_the_shell { equal(bare(Answered::refused_method("POST"))) }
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
                    to is_a_406 { equal(in_context(bare(Answered::refusal(406)))) }
                    when the_method_is_head {
                        let method = "HEAD";
                        to is_a_406 { equal(in_context(bare(Answered::refusal(406)))) }
                    }
                    when the_method_is_delete {
                        let method = "DELETE";
                        to is_a_405 { equal(bare(Answered::refused_method("GET, HEAD, POST"))) }
                    }
                }
                when the_name_is_the_file_of_a_published_page {
                    let storage = Storage::PublishedPage(Naming::ItsName);
                    to is_a_405 { equal(bare(Answered::refused_method("POST"))) }
                    when the_method_is_head {
                        let method = "HEAD";
                        to is_a_405 { equal(bare(Answered::refused_method("POST"))) }
                    }
                }
            }
            when the_route_is_the_package_service {
                let route = Route::Package;
                to serves_the_file { equal(file("world!")) }
                when the_method_is_head {
                    let method = "HEAD";
                    to serves_the_file { equal(file("world!")) }
                }
                when nothing_is_at_the_name {
                    let storage = Storage::NoEntry;
                    to is_a_404 { equal(bare(Answered::refusal(404))) }
                    when the_method_is_head {
                        let method = "HEAD";
                        to is_a_404 { equal(bare(Answered::refusal(404))) }
                    }
                }
                when the_name_is_below_a_regular_file {
                    let storage = Storage::BelowARegularFile;
                    to is_a_404 { equal(bare(Answered::refusal(404))) }
                }
                when the_name_is_longer_than_the_file_system_holds {
                    let storage = Storage::OverlongName;
                    to is_a_404_without_a_report { equal(bare(Answered::refusal(404))) }
                }
                when the_name_is_a_directory {
                    let storage = Storage::Directory;
                    to is_a_404 { equal(bare(Answered::refusal(404))) }
                }
                when the_served_directory_does_not_exist {
                    let storage = Storage::NoServedDirectory;
                    to is_a_404 { equal(bare(Answered::refusal(404))) }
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
                    to is_a_406 { equal(bare(Answered::refusal(406))) }
                }
                when the_request_accepts_br_and_gzip {
                    let storage = Storage::Br(Sibling::Absent);
                    to serves_the_gzip_sibling { equal(gzip("gzip-bytes")) }
                    when the_br_sibling_is_a_directory {
                        let storage = Storage::Br(Sibling::Directory);
                        to serves_the_gzip_sibling { equal(gzip("gzip-bytes")) }
                    }
                    when the_br_sibling_has_no_permissions {
                        let storage = Storage::Br(Sibling::WithoutReadPermission);
                        to is_a_reported_500 { equal(unserved("/pkg/app.js", DENIED)) }
                    }
                    when the_br_sibling_is_a_symlink_to_the_file_of_a_published_page {
                        let storage = Storage::Br(Sibling::LinkToAPage);
                        to serves_the_gzip_sibling { equal(gzip("gzip-bytes")) }
                    }
                }
                when the_request_accepts_gzip {
                    let storage = Storage::GzipSibling(Gz::LinkToARegularFile, Accepting::Gzip);
                    to serves_the_gzip_sibling { equal(gzip("gzip-bytes")) }
                    when the_gzip_sibling_is_a_symlink_to_the_file_of_a_published_page {
                        let storage = Storage::GzipSibling(Gz::LinkToAPage, Accepting::Gzip);
                        to serves_the_file { equal(file("world!")) }
                        when the_file_of_the_page_is_in_another_directory {
                            let storage = Storage::GzipSibling(Gz::LinkToAPageInAnotherDirectory, Accepting::Gzip);
                            to serves_the_file { equal(file("world!")) }
                        }
                        when the_symlink_goes_through_a_symlink_to_the_directory_of_the_page {
                            let storage = Storage::GzipSibling(Gz::LinkToAPageThroughALinkedDirectory, Accepting::Gzip);
                            to serves_the_file { equal(file("world!")) }
                        }
                        when the_request_refuses_identity {
                            let storage = Storage::GzipSibling(Gz::LinkToAPage, Accepting::GzipWithoutIdentity);
                            to is_a_406 { equal(bare(Answered::refusal(406))) }
                        }
                    }
                }
                when the_name_is_the_file_of_a_published_page {
                    let storage = Storage::PublishedPage(Naming::ItsName);
                    to is_a_404 { equal(bare(Answered::refusal(404))) }
                    when the_method_is_head {
                        let method = "HEAD";
                        to is_a_404 { equal(bare(Answered::refusal(404))) }
                    }
                    when the_request_accepts_br_and_gzip_and_a_gzip_sibling_is_stored {
                        let storage = Storage::PublishedPageWithAGzipSibling;
                        to is_a_404 { equal(bare(Answered::refusal(404))) }
                    }
                    when the_request_refuses_each_stored_coding {
                        let storage = Storage::PublishedPageInARefusedCoding;
                        to is_a_404 { equal(bare(Answered::refusal(404))) }
                    }
                    when the_metadata_directory_has_no_permissions {
                        let storage = Storage::PublishedPageInAMetadataDirectoryWithoutPermissions;
                        to is_a_reported_500 { equal(unserved("/pkg/go.html", DENIED)) }
                    }
                }
                when a_regular_file_is_at_the_name_of_the_metadata_directory {
                    let storage = Storage::FileAtTheNameOfTheMetadataDirectory(Requested::AnHtmlFile);
                    to is_a_404 { equal(bare(Answered::refusal(404))) }
                    when the_name_is_that_of_a_text_file {
                        let storage = Storage::FileAtTheNameOfTheMetadataDirectory(Requested::ATextFile);
                        to is_a_404 { equal(bare(Answered::refusal(404))) }
                    }
                }
                when the_name_is_an_html_file_without_a_record_next_to_a_published_page {
                    let storage = Storage::HtmlWithoutARecordNextToAPage;
                    to serves_the_file { equal(file("own")) }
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
        let _laid = taken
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
