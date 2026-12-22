use super::*;
use crate::entry::RefusalKind;
use crate::files::{Coding, FileRefusal, Precompressed};
use crate::render::PageSelection;
use crate::tests::support::{
    self,
    collection::contain_exactly,
    http::{self, Call},
    wire::{self, Framing, MemoryPeer},
};
use futures::{StreamExt, channel::oneshot, future::poll_fn};
use leptos::prelude::*;
use lets_expect::*;
use ntex::{
    http::Method,
    io::{Io, IoConfig, testing::IoTest},
};
use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    error::Error,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

struct OneBody(Option<Result<Bytes, Rc<dyn Error>>>);
impl MessageBody for OneBody {
    fn size(&self) -> BodySize {
        BodySize::Stream
    }
    fn poll_next_chunk(
        &mut self,
        _: &mut Context<'_>,
    ) -> Poll<Option<Result<Bytes, Rc<dyn Error>>>> {
        Poll::Ready(self.0.take())
    }
}
#[derive(Debug, PartialEq)]
struct Observation {
    terminated: bool,
    original_result: bool,
    original_size: bool,
}

async fn scope(version: Version, fails: bool) -> Observation {
    let (_peer, transport) = IoTest::create();
    let io = Io::new(transport, ntex::SharedCfg::default());
    let error: Rc<dyn Error> = Rc::new(std::io::Error::other("original-body-error"));
    let item = if fails {
        Err(error.clone())
    } else {
        Ok(Bytes::from_static(b"body"))
    };
    let response = HttpResponse::Ok().body(Body::from_message(OneBody(Some(item))));
    let mut response = contain(version, Some(io.get_ref().clone()), response, Exit::Service);
    let mut body = response.take_body();
    let original_size = body.size() == BodySize::Stream;
    let result = poll_fn(|cx| body.poll_next_chunk(cx)).await;
    let original_result = match result {
        Some(Err(actual)) => fails && Rc::ptr_eq(&actual, &error),
        Some(Ok(bytes)) => !fails && bytes == b"body"[..],
        None => false,
    };
    Observation {
        terminated: !io.is_active(),
        original_result,
        original_size,
    }
}
fn preserved(terminated: bool) -> impl Fn(&Observation) -> AssertionResult {
    equal(Observation {
        terminated,
        original_result: true,
        original_size: true,
    })
}
lets_expect! {
    expect(crate::tests::support::runtime::run(move || scope(version, fails))) as response_error_scope {
        let version = Version::HTTP_11;
        let fails = false;
        to preserve_success { preserved(false) }
        when body_fails { let fails = true; to contain_http1_error { preserved(true) } }
        when protocol_is_http10 {
            let version = Version::HTTP_10;
            to preserve_success { preserved(false) }
            when body_fails { let fails = true; to contain_http1_error { preserved(true) } }
        }
        when protocol_is_http2 {
            let version = Version::HTTP_2;
            to preserve_success { preserved(false) }
            when body_fails { let fails = true; to leave_stream_error_to_http2 { preserved(false) } }
        }
    }
}

#[derive(Clone, Copy)]
struct Marker(u8);
struct Producer {
    polls: Rc<Cell<usize>>,
    dropped: Rc<RefCell<Option<u8>>>,
}
impl futures::Stream for Producer {
    type Item = std::io::Result<Bytes>;
    fn poll_next(
        self: std::pin::Pin<&mut Self>,
        _: &mut Context<'_>,
    ) -> Poll<Option<std::io::Result<Bytes>>> {
        self.polls.set(self.polls.get() + 1);
        Poll::Ready(Some(Err(std::io::Error::other(
            "body must not run for HEAD",
        ))))
    }
}
impl Drop for Producer {
    fn drop(&mut self) {
        *self.dropped.borrow_mut() = use_context::<Marker>().map(|v| v.0);
    }
}
#[derive(Debug, PartialEq)]
struct Lifetime {
    size: BodySize,
    polls: usize,
    /// The producer was not dropped before the body was.
    held_until_the_body_is_dropped: bool,
    drop_context: Option<u8>,
    cleaned: usize,
    caller: Option<u8>,
}
/// Finishes, for HEAD, a reply of a page owned by a life whose HTML a
/// [`Producer`] that the life holds yields, and drops its body unpolled, as
/// the HTTP/1 and HTTP/2 services of ntex 4.13 drop it.
async fn head_reply_of_a_life() -> Lifetime {
    let caller = Owner::new();
    caller.set();
    provide_context(Marker(7));
    let life = crate::owner::Life::root(crate::owner::Tasks::Run, None, None);
    let cleaned = Arc::new(AtomicUsize::new(0));
    let cleanup_count = cleaned.clone();
    life.enter(|| {
        provide_context(Marker(42));
        on_cleanup(move || {
            cleanup_count.fetch_add(1, Ordering::SeqCst);
        });
    })
    .expect("the life runs");
    let polls = Rc::new(Cell::new(0));
    let dropped = Rc::new(RefCell::new(None));
    let body = PageBody::of(
        Producer {
            polls: polls.clone(),
            dropped: dropped.clone(),
        },
        PageSelection::of(&HeaderMap::new()),
    );
    let request = ntex::web::test::TestRequest::default()
        .method(Method::HEAD)
        .to_http_request();
    let mut response = Reply::page(body, ResponseParts::default())
        .owned_by(life)
        .finish(&request);
    let body = response.take_body();
    let size = body.size();
    let held_until_the_body_is_dropped = dropped.borrow().is_none();
    drop(body);
    drop(response);
    let result = Lifetime {
        size,
        polls: polls.get(),
        held_until_the_body_is_dropped,
        drop_context: *dropped.borrow(),
        cleaned: cleaned.load(Ordering::SeqCst),
        caller: use_context::<Marker>().map(|v| v.0),
    };
    caller.unset_with_forced_cleanup();
    result
}
/// Whether `observed` is the [`Lifetime`] of a producer that was never
/// polled, was held until the body was dropped and was then dropped inside
/// the life with its context and after its cleanup ran once, with the
/// context of the caller current again.
fn unpolled_inside_the_life(observed: &Lifetime) -> AssertionResult {
    equal(Lifetime {
        size: BodySize::Stream,
        polls: 0,
        held_until_the_body_is_dropped: true,
        drop_context: Some(42),
        cleaned: 1,
        caller: Some(7),
    })(observed)
}
lets_expect! {
    expect(crate::tests::support::runtime::run(head_reply_of_a_life)) as the_head_page_body_of_a_life {
        when dropped_without_poll {
            to preserves_the_unpolled_producer_lifetime { unpolled_inside_the_life }
        }
    }
}

/// What the wire carried for HEAD of a file of the file fallback whose
/// context callback empties the file, and for a GET of another route sent
/// after it on the same connection: the status and the `content-length`
/// lines of the response to HEAD, and the status and the body of the
/// response to GET.
#[derive(Debug, PartialEq)]
struct AfterTruncation {
    head_status: u16,
    head_length: Vec<Vec<u8>>,
    next_status: u16,
    next_body: wire::Body,
}
async fn head_of_a_truncated_file() -> AfterTruncation {
    let directory = crate::tests::support::root::TempRoot::new("head_file_truncation");
    let path = directory.join("file.txt");
    std::fs::write(&path, "body").unwrap();
    let options = LeptosOptions::builder()
        .output_name("head_file")
        .site_root(directory.to_string_lossy().into_owned())
        .site_pkg_dir("")
        .build();
    let mut peer = MemoryPeer::serve(
        ntex::web::App::new()
            .with_config(ntex::web::WebAppConfig::new().set_value(options))
            .service(ntex::web::resource("/next").to(async || HttpResponse::Ok().body("next")))
            .route(
                "/{tail}*",
                crate::file_and_error_handler_with_context(
                    move || std::fs::write(&path, "").unwrap(),
                    |_: LeptosOptions| view! { <p>"missing"</p> },
                ),
            ),
    )
    .await;
    let head = Call {
        method: "HEAD",
        ..Call::get("/file.txt").header("host", "example.test")
    };
    let next = Call::get("/next").header("host", "example.test");
    let mut bytes = wire::request(&head, wire::Version::Http11, Framing::ContentLength);
    bytes.extend(wire::request(
        &next,
        wire::Version::Http11,
        Framing::ContentLength,
    ));
    peer.send(&bytes);
    let of_head = peer.response(&head).await;
    let of_next = peer.response(&next).await;
    drop(directory);
    AfterTruncation {
        head_status: of_head.head.status,
        head_length: of_head
            .head
            .values("content-length")
            .into_iter()
            .map(<[u8]>::to_vec)
            .collect(),
        next_status: of_next.head.status,
        next_body: of_next.body,
    }
}
lets_expect! {
    expect(support::runtime::run(head_of_a_truncated_file)) as the_head_file_response_after_truncation {
        to keeps_the_size_of_the_opened_file_and_the_next_response {
            equal(AfterTruncation {
                head_status: 200,
                head_length: vec![b"4".to_vec()],
                next_status: 200,
                next_body: wire::Body::Complete(b"next".to_vec()),
            })
        }
    }
}

/// A field of each class, with its class, and `content-language`, the field
/// of selection that a revalidation leaves out.
const SAMPLES: [(&str, FieldClass); 5] = [
    ("etag", FieldClass::Content),
    ("content-location", FieldClass::Selection),
    ("content-language", FieldClass::Selection),
    ("cache-control", FieldClass::Freshness),
    ("x-application", FieldClass::Application),
];

/// The pairs of a field of [`SAMPLES`] and an authorship whose field joins
/// a response, as the section "Header fields" of the rustdoc of
/// `ResponseOptions` states them.
const JOINING: [(&str, Authorship); 14] = [
    ("etag", Authorship::Application),
    ("content-location", Authorship::Application),
    ("content-language", Authorship::Application),
    ("cache-control", Authorship::Application),
    ("x-application", Authorship::Application),
    ("content-location", Authorship::Stored),
    ("content-language", Authorship::Stored),
    ("cache-control", Authorship::Stored),
    ("x-application", Authorship::Stored),
    ("content-location", Authorship::Revalidated),
    ("cache-control", Authorship::Revalidated),
    ("x-application", Authorship::Revalidated),
    ("x-application", Authorship::Refused),
    ("x-application", Authorship::Switching),
];

/// The classes of fields that no field of [`SAMPLES`] is of.
fn classes_without_a_sample() -> Vec<FieldClass> {
    FieldClass::ALL
        .iter()
        .copied()
        .filter(|class| !SAMPLES.iter().any(|(_, of)| of == class))
        .collect()
}

/// The pairs of a field of [`SAMPLES`] and an authorship for which
/// [`applies`] holds and the pair is not in [`JOINING`], or the other way
/// round.
fn applied_unlike_joining() -> Vec<(&'static str, Authorship)> {
    SAMPLES
        .iter()
        .flat_map(|&(name, class)| {
            Authorship::ALL
                .iter()
                .map(move |&authorship| (name, class, authorship))
        })
        .filter(|&(name, class, authorship)| {
            applies(&HeaderName::from_static(name), class, authorship)
                != JOINING.contains(&(name, authorship))
        })
        .map(|(name, _, authorship)| (name, authorship))
        .collect()
}

/// A response and what [`apply`] left of the fields of the application on
/// it.
#[derive(Debug, PartialEq)]
struct Applied {
    status: u16,
    /// The names among `etag`, `content-language`, `cache-control`,
    /// `x-application` and `upgrade` that the response carries, in this
    /// order.
    fields: Vec<&'static str>,
}

/// What [`apply`] makes, for `authorship`, of a `400` response without
/// fields and parts that set the status `202` and `etag`,
/// `content-language`, `cache-control`, `x-application` and `upgrade`.
fn applied(authorship: Authorship) -> Applied {
    let names = [
        "etag",
        "content-language",
        "cache-control",
        "x-application",
        "upgrade",
    ];
    let mut parts = ResponseParts {
        status: Some(StatusCode::ACCEPTED),
        ..Default::default()
    };
    for name in names {
        parts.insert_header(
            ntex::http::header::HeaderName::from_static(name),
            ntex::http::header::HeaderValue::from_static("x-app"),
        );
    }
    let mut response = HttpResponse::BadRequest().build();
    apply(&mut response, parts, authorship);
    Applied {
        status: response.status().as_u16(),
        fields: names
            .into_iter()
            .filter(|name| response.headers().contains_key(*name))
            .collect(),
    }
}

lets_expect! {
    expect(classes_without_a_sample()) as the_sample_fields {
        to are_of_each_class { equal(Vec::<FieldClass>::new()) }
    }

    expect(applied_unlike_joining()) as the_sample_fields_for_each_authorship {
        to join_a_response_as_the_rustdoc_of_response_options_states {
            equal(Vec::<(&'static str, Authorship)>::new())
        }
    }

    expect(applied(authorship)) as the_parts_that_the_application_set {
        when the_application_wrote_the_content {
            let authorship = Authorship::Application;
            to replace_the_status_and_join_each_field_but_the_transport_ones {
                equal(Applied {
                    status: 202,
                    fields: vec!["etag", "content-language", "cache-control", "x-application"],
                })
            }
        }
        when a_stored_file_wrote_the_content {
            let authorship = Authorship::Stored;
            to keep_the_status_and_join_each_field_but_the_content_and_transport_ones {
                equal(Applied {
                    status: 400,
                    fields: vec!["content-language", "cache-control", "x-application"],
                })
            }
        }
        when a_stored_file_revalidated_the_copy_of_the_client {
            let authorship = Authorship::Revalidated;
            to keep_the_status_and_join_the_freshness_and_application_fields_but_the_language {
                equal(Applied {
                    status: 400,
                    fields: vec!["cache-control", "x-application"],
                })
            }
        }
        when the_adapter_refused {
            let authorship = Authorship::Refused;
            to keep_the_status_and_join_the_application_fields {
                equal(Applied {
                    status: 400,
                    fields: vec!["x-application"],
                })
            }
        }
    }
}

/// A field of each class of [`field_rule`]: `upgrade`, of
/// [`FieldRule::Protocol`], and the first field of [`SAMPLES`] of each
/// [`FieldClass`], in the order of [`FieldClass::ALL`]. A class without a
/// field of [`SAMPLES`] is left out here, and [`classes_without_a_sample`]
/// names it.
fn of_each_rule() -> Vec<&'static str> {
    std::iter::once("upgrade")
        .chain(FieldClass::ALL.iter().filter_map(|class| {
            SAMPLES
                .iter()
                .find(|(_, of)| of == class)
                .map(|(name, _)| *name)
        }))
        .collect()
}

/// The header map with the values `values` of the fields `names`, each
/// field with each value, in this order.
fn fields_with(names: &[&'static str], values: &[&'static str]) -> HeaderMap {
    let mut fields = HeaderMap::new();
    for name in names {
        for value in values {
            fields.append(
                HeaderName::from_static(name),
                HeaderValue::from_static(value),
            );
        }
    }
    fields
}

/// The lines of the [`switching_fields`] of a response with the fields
/// `answered` and of parts with the fields `set`, when the application set
/// any, ordered by name, each name with its values in their order.
fn switching(answered: HeaderMap, set: Option<HeaderMap>) -> Vec<(String, String)> {
    let parts = set.map(|headers| ResponseParts {
        status: None,
        headers,
    });
    http::fields(&switching_fields(&answered, parts))
}

/// `name: value`, as a line of [`switching`].
fn line(name: &str, value: &str) -> (String, String) {
    (name.to_owned(), value.to_owned())
}

lets_expect! {
    expect(switching(answered, set)) as the_fields_of_the_application_for_the_101 {
        let answered = fields_with(&of_each_rule(), &["answered"]);
        let set: Option<HeaderMap> = None;
        to are_its_application_fields_alone { equal(vec![line("x-application", "answered")]) }
        when the_response_has_several_values_of_a_field {
            let answered = fields_with(&of_each_rule(), &["first", "second"]);
            to keep_each_value_in_its_order {
                equal(vec![line("x-application", "first"), line("x-application", "second")])
            }
        }
        when the_application_set_fields_through_response_options {
            let set = Some(fields_with(&of_each_rule(), &["set"]));
            to join_its_application_fields_after_those_of_the_response {
                equal(vec![line("x-application", "answered"), line("x-application", "set")])
            }
            when the_response_has_no_fields {
                let answered = HeaderMap::new();
                to are_the_application_fields_set_alone { equal(vec![line("x-application", "set")]) }
            }
            when a_field_set_takes_one_value {
                let answered = fields_with(&["location"], &["/answered"]);
                let set = Some(fields_with(&["location"], &["/first", "/set"]));
                to is_the_last_value_set_in_place_of_that_of_the_response {
                    equal(vec![line("location", "/set")])
                }
            }
        }
    }
}

/// The `If-Range` of a request.
#[derive(Clone, Copy)]
enum IfRange {
    Absent,
    /// The `ETag` that ntex-files sends with the file.
    TheTagOfTheFile,
    /// `"other"`, a tag that the file does not have.
    AnotherTag,
}

/// The status and the `Content-Language` of the response that
/// [`Reply::finish`] gives for the
/// [`Representation::of_file`](crate::representation::Representation::of_file)
/// of a file of the six bytes `abcdef`, that
/// [`serve`](crate::files::serve) evaluates with the parts of a page that
/// set the status `base` and `Content-Language: de`, for a request with
/// `method`, `If-None-Match: if_none_match`, `Range: range` and
/// `if_range`, each when it is set. The tag of
/// [`IfRange::TheTagOfTheFile`] is read from the response of ntex-files to
/// a request without header fields.
fn language_of_a_page_file(
    method: Method,
    base: u16,
    if_none_match: Option<&'static str>,
    range: Option<&'static str>,
    if_range: IfRange,
) -> (u16, Option<String>) {
    let root = crate::tests::support::root::TempRoot::new("language_of_a_page_file");
    let path = root.join("page.html");
    std::fs::write(&path, "abcdef").unwrap();
    let named =
        || ntex_files::NamedFile::from_file(std::fs::File::open(&path).unwrap(), &path).unwrap();
    let open = || {
        crate::representation::Representation::of_file(
            crate::fs_boundary::Opened::of(std::fs::File::open(&path).unwrap()),
            &path,
            Coding::NotNegotiated,
        )
        .unwrap()
    };
    let mut request = ntex::web::test::TestRequest::default().method(method);
    if let Some(if_none_match) = if_none_match {
        request = request.header(header::IF_NONE_MATCH, if_none_match);
    }
    if let Some(range) = range {
        request = request.header(header::RANGE, range);
    }
    match if_range {
        IfRange::Absent => {}
        IfRange::TheTagOfTheFile => {
            let tag = named()
                .into_response(&ntex::web::test::TestRequest::default().to_http_request())
                .headers()
                .get(header::ETAG)
                .expect("ntex-files sends the ETag of the file")
                .clone();
            request = request.header(header::IF_RANGE, tag);
        }
        IfRange::AnotherTag => request = request.header(header::IF_RANGE, "\"other\""),
    }
    let request = request.to_http_request();
    let mut parts = ResponseParts {
        status: Some(StatusCode::from_u16(base).unwrap()),
        ..Default::default()
    };
    parts.insert_header(header::CONTENT_LANGUAGE, HeaderValue::from_static("de"));
    let response = crate::files::serve(open(), &request, Some(parts)).finish(&request);
    (
        response.status().as_u16(),
        http::field(response.headers(), header::CONTENT_LANGUAGE),
    )
}

/// `language` as the `Content-Language` of a response.
fn language(language: &str) -> Option<String> {
    Some(language.to_owned())
}

lets_expect! {
    expect(language_of_a_page_file(method, base, if_none_match, range, if_range)) as the_language_that_a_static_page_set_for_its_file {
        let method = Method::GET;
        let base = 200;
        let if_none_match = None;
        let range = None;
        let if_range = IfRange::Absent;

        to is_sent_with_its_200 { equal((200, language("de"))) }

        when the_copy_of_the_client_is_current {
            let if_none_match = Some("*");
            to is_left_out_of_the_304 { equal((304, None)) }
        }

        when the_request_has_a_range {
            let range = Some("bytes=0-1");
            to is_sent_with_the_206 { equal((206, language("de"))) }

            when the_if_range_of_the_request_is_the_tag_of_the_file {
                let if_range = IfRange::TheTagOfTheFile;
                to is_left_out_of_the_206 { equal((206, None)) }
            }

            when the_if_range_of_the_request_is_another_tag {
                let if_range = IfRange::AnotherTag;
                to is_sent_with_the_whole_200 { equal((200, language("de"))) }
            }
        }

        when the_page_set_another_status_of_success {
            let base = 201;
            to is_sent_with_that_status { equal((201, language("de"))) }
        }

        when the_page_set_206 {
            let base = 206;
            to is_sent_with_the_206 { equal((206, language("de"))) }

            when the_request_has_an_if_range {
                let if_range = IfRange::AnotherTag;
                to is_left_out_of_the_206 { equal((206, None)) }
            }
        }

        when the_page_set_304 {
            let base = 304;
            to is_left_out_of_the_304 { equal((304, None)) }

            when the_request_has_a_condition {
                let if_none_match = Some("\"other\"");
                to is_left_out_of_the_304 { equal((304, None)) }
            }

            when the_method_is_head {
                let method = Method::HEAD;
                to is_left_out_of_the_304 { equal((304, None)) }
            }
        }

        when the_page_set_another_redirection {
            let base = 302;

            when the_request_has_a_condition {
                let if_none_match = Some("\"other\"");
                to is_sent_with_that_status { equal((302, language("de"))) }
            }
        }
    }
}

/// The variants of [`Refusal`] whose [`RefusalKind::sample`] is of another
/// variant.
fn samples_of_another_kind() -> Vec<RefusalKind> {
    RefusalKind::ALL
        .iter()
        .copied()
        .filter(|&kind| kind.sample().kind() != kind)
        .collect()
}

/// A response, as a client reads it: its status, its reason phrase when
/// one is set, its header fields, sorted by name, and its body.
#[derive(Debug, PartialEq)]
struct Answer {
    status: u16,
    reason: Option<&'static str>,
    fields: Vec<(String, String)>,
    body: String,
}

/// The response of [`RefusalKind::sample`] of `kind` to a request whose
/// application has no state.
async fn answer_of(kind: RefusalKind) -> Answer {
    let request = ntex::web::test::TestRequest::default().to_http_request();
    let mut response = kind.sample().response(&request);
    let status = response.status().as_u16();
    let reason = response.head().reason;
    let fields = http::fields(response.headers());
    let mut body = response.take_body();
    let mut bytes = Vec::new();
    while let Some(chunk) = poll_fn(|cx| body.poll_next_chunk(cx)).await {
        bytes.extend_from_slice(&chunk.expect("the body of a refusal yields its bytes"));
    }
    Answer {
        status,
        reason,
        fields,
        body: String::from_utf8_lossy(&bytes).into_owned(),
    }
}

/// What the application registers as its `PanicResponse`.
#[derive(Clone, Copy, Debug)]
enum Registered {
    /// No `PanicResponse`.
    Nothing,
    /// A function that answers with the status and no body.
    Status(u16),
    /// A function that answers with the status, the `Cache-Control` and no
    /// body.
    StatusWithCacheControl(u16, &'static str),
    /// A function that panics, through `resume_unwind`.
    Panicking,
}

/// The response of [`RefusalKind::ApplicationPanic`], as
/// [`answer_to_a_panic`] reads it.
#[derive(Debug, PartialEq)]
struct PanicAnswer {
    status: u16,
    /// Whether `PanicResponse::is_answer` takes the response for the answer
    /// to a panic.
    taken_for_the_answer: bool,
    /// The lines of its `Cache-Control`.
    cache_control: Vec<String>,
}

/// The [`PanicAnswer`] of the response of [`RefusalKind::ApplicationPanic`]
/// to a request whose application registers `registered`.
fn answer_to_a_panic(registered: Registered) -> PanicAnswer {
    let mut request = ntex::web::test::TestRequest::default();
    let status = |status| StatusCode::from_u16(status).unwrap();
    match registered {
        Registered::Nothing => {}
        Registered::Status(code) => {
            request = request.app_value(crate::PanicResponse::new(move |_| {
                HttpResponse::builder(status(code)).build()
            }));
        }
        Registered::StatusWithCacheControl(code, cache_control) => {
            request = request.app_value(crate::PanicResponse::new(move |_| {
                HttpResponse::builder(status(code))
                    .header(header::CACHE_CONTROL, cache_control)
                    .build()
            }));
        }
        Registered::Panicking => {
            // `resume_unwind` does not invoke the panic hook.
            request = request.app_value(crate::PanicResponse::new(|_| {
                std::panic::resume_unwind(Box::new("the panic response panics"))
            }));
        }
    }
    let response = RefusalKind::ApplicationPanic
        .sample()
        .response(&request.to_http_request());
    let cache_control = http::field_lines(response.headers(), header::CACHE_CONTROL);
    PanicAnswer {
        status: response.status().as_u16(),
        taken_for_the_answer: crate::PanicResponse::is_answer(&response),
        cache_control,
    }
}

/// The lines of a `Cache-Control` of one line, `line`.
fn one_line(line: &str) -> Vec<String> {
    vec![line.to_owned()]
}

/// `pairs` as owned header fields.
fn owned(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs
        .iter()
        .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
        .collect()
}

/// An [`Answer`] with `status`, no reason phrase, the header field
/// `cache-control: no-store` alone and no body.
fn refused(status: u16) -> Answer {
    Answer {
        status,
        reason: None,
        fields: owned(&[("cache-control", "no-store")]),
        body: String::new(),
    }
}

lets_expect! {
    expect(answer_to_a_panic(registered)) as the_answer_to_a_panic_of_application_code {
        let registered = Registered::Nothing;
        to is_a_500_taken_for_the_answer_to_a_panic_with_no_store {
            equal(PanicAnswer { status: 500, taken_for_the_answer: true, cache_control: one_line("no-store") })
        }
        when the_application_registers_a_panic_response {
            let registered = Registered::Status(418);
            to is_that_response_taken_for_the_answer_to_a_panic_as_it_was_built {
                equal(PanicAnswer { status: 418, taken_for_the_answer: true, cache_control: Vec::new() })
            }
            when that_response_has_its_own_cache_control {
                let registered = Registered::StatusWithCacheControl(418, "public, max-age=60");
                to is_that_response_taken_for_the_answer_to_a_panic_as_it_was_built {
                    equal(PanicAnswer { status: 418, taken_for_the_answer: true, cache_control: one_line("public, max-age=60") })
                }
            }
            when that_response_has_the_status_100 {
                let registered = Registered::Status(100);
                to is_a_500_taken_for_the_answer_to_a_panic_with_no_store {
                    equal(PanicAnswer { status: 500, taken_for_the_answer: true, cache_control: one_line("no-store") })
                }
            }
            when that_response_has_the_status_101 {
                let registered = Registered::Status(101);
                to is_a_500_taken_for_the_answer_to_a_panic_with_no_store {
                    equal(PanicAnswer { status: 500, taken_for_the_answer: true, cache_control: one_line("no-store") })
                }
            }
            when that_response_has_the_status_103 {
                let registered = Registered::Status(103);
                to is_a_500_taken_for_the_answer_to_a_panic_with_no_store {
                    equal(PanicAnswer { status: 500, taken_for_the_answer: true, cache_control: one_line("no-store") })
                }
            }
            when its_function_panics {
                let registered = Registered::Panicking;
                to is_a_500_taken_for_the_answer_to_a_panic_with_no_store {
                    equal(PanicAnswer { status: 500, taken_for_the_answer: true, cache_control: one_line("no-store") })
                }
            }
        }
    }

    expect(samples_of_another_kind()) as the_samples_of_the_refusals {
        to are_each_of_their_own_kind { equal(Vec::<RefusalKind>::new()) }
    }

    expect(crate::tests::support::runtime::run(move || answer_of(kind))) as the_response_of_a_refusal {
        when the_options_are_missing {
            let kind = RefusalKind::MissingOptions;
            to is_an_empty_500 { equal(refused(500)) }
        }
        when the_request_scope_is_missing {
            let kind = RefusalKind::MissingScope;
            to is_an_empty_500 { equal(refused(500)) }
        }
        when the_application_panicked_without_a_panic_response {
            let kind = RefusalKind::ApplicationPanic;
            to is_an_empty_500 { equal(refused(500)) }
        }
        when the_rendering_mode_is_unsupported {
            let kind = RefusalKind::UnsupportedSsrMode;
            to is_a_500_that_says_so {
                equal(Answer {
                    body: "This rendering mode is not supported.".to_owned(),
                    ..refused(500)
                })
            }
        }
        when the_status_of_the_application_is_informational {
            let kind = RefusalKind::InformationalStatus;
            to is_an_empty_500 { equal(refused(500)) }
        }
        when nothing_is_at_the_path {
            let kind = RefusalKind::NotFound;
            to is_an_empty_404 { equal(refused(404)) }
        }
        when each_stored_coding_is_refused {
            let kind = RefusalKind::NotAcceptable;
            to is_an_empty_406 { equal(refused(406)) }
        }
        when the_lookup_of_a_file_failed {
            let kind = RefusalKind::LookupFailed;
            to is_an_empty_500 { equal(refused(500)) }
        }
        when a_precondition_of_the_request_fails_for_a_file {
            let kind = RefusalKind::PreconditionFailed;
            to is_an_empty_412 { equal(refused(412)) }
        }
        when no_range_of_the_request_is_in_a_file {
            let kind = RefusalKind::RangeNotSatisfiable;
            to is_a_416_that_states_the_size_of_the_file {
                equal(Answer {
                    fields: owned(&[("cache-control", "no-store"), ("content-range", "bytes */6")]),
                    ..refused(416)
                })
            }
        }
        when a_file_cannot_be_read {
            let kind = RefusalKind::Unreadable;
            to is_an_empty_500 { equal(refused(500)) }
        }
        when no_server_function_is_at_the_path {
            let kind = RefusalKind::UnknownServerFn;
            to is_a_400_that_names_the_path_and_the_likely_causes {
                equal(Answer {
                    body: "Could not find a server function at the route /api/f. \n\nIt's likely that either\n1. The API prefix you specify in the `#[server]` macro doesn't match the prefix at which your server function handler is mounted, or\n2. You are on a platform that doesn't support automatic server function registration and you need to call register_explicit() on the server function type, somewhere in your `main` function.".to_owned(),
                    ..refused(400)
                })
            }
        }
        when the_server_functions_at_the_path_take_other_methods {
            let kind = RefusalKind::MethodNotAllowed;
            to is_a_405_that_allows_their_methods {
                equal(Answer {
                    fields: owned(&[("allow", "GET, POST"), ("cache-control", "no-store")]),
                    body: "Server function at route /api/f does not accept method PUT.".to_owned(),
                    ..refused(405)
                })
            }
        }
        when the_method_is_not_one_that_the_adapter_answers_at_the_path {
            let kind = RefusalKind::UnlistedMethod;
            to is_an_empty_405_that_allows_those_methods {
                equal(Answer {
                    fields: owned(&[("allow", "GET, HEAD"), ("cache-control", "no-store")]),
                    ..refused(405)
                })
            }
        }
        when the_payload_exceeds_the_limit {
            let kind = RefusalKind::PayloadTooLarge;
            to is_a_413_that_states_the_limit {
                equal(Answer {
                    fields: owned(&[("cache-control", "no-store"), ("content-type", "text/plain; charset=utf-8")]),
                    body: "payload exceeds limit of 64 bytes".to_owned(),
                    ..refused(413)
                })
            }
        }
        when the_handshake_misses_a_requirement {
            let kind = RefusalKind::Handshake;
            to is_the_refusal_of_that_requirement {
                equal(Answer {
                    reason: Some("Unsupported version"),
                    fields: owned(&[("cache-control", "no-store"), ("sec-websocket-version", "13")]),
                    ..refused(400)
                })
            }
        }
        when a_limit_of_static_generation_refused {
            let kind = RefusalKind::Capacity;
            to is_an_empty_503 { equal(refused(503)) }
        }
        when static_generation_failed {
            let kind = RefusalKind::StaticUnavailable;
            to is_an_empty_500 { equal(refused(500)) }
        }
        when the_response_of_a_server_function_is_unavailable {
            let kind = RefusalKind::ValueUnavailable;
            to is_an_empty_500 { equal(refused(500)) }
        }
        when the_body_of_the_request_failed {
            let kind = RefusalKind::BodyFailed;
            to is_an_empty_400 { equal(refused(400)) }
        }
    }
}

/// The status and the header fields, sorted by name, of the response that
/// [`Reply::finish`] gives for the refusal `refusal` of the evaluation of a
/// file chosen as `coding` says, after parts that set the status `202`,
/// `x-app` as the value of `etag`, `content-location`, `content-encoding`
/// and `x-application`, `public, max-age=60` as the value of
/// `cache-control` and a date as the value of `expires`.
fn refused_file(refusal: FileRefusal, coding: Coding) -> (u16, Vec<(String, String)>) {
    let mut parts = ResponseParts {
        status: Some(StatusCode::ACCEPTED),
        ..Default::default()
    };
    for (name, value) in [
        ("etag", "x-app"),
        ("content-location", "x-app"),
        ("content-encoding", "x-app"),
        ("cache-control", "public, max-age=60"),
        ("expires", "Thu, 01 Jan 2099 00:00:00 GMT"),
        ("x-application", "x-app"),
    ] {
        parts.insert_header(
            HeaderName::from_static(name),
            HeaderValue::from_static(value),
        );
    }
    let request = ntex::web::test::TestRequest::default().to_http_request();
    let response = Reply::refused(super::super::Refusal::File { refusal, coding }, Some(parts))
        .finish(&request);
    let fields = http::fields(response.headers());
    (response.status().as_u16(), fields)
}

lets_expect! {
    expect(refused_file(refusal, coding)) as the_refusal_of_the_evaluation_of_a_file {
        let coding = Coding::NotNegotiated;

        when a_precondition_fails {
            let refusal = FileRefusal::PreconditionFailed;
            to is_a_412_with_no_store_and_the_application_fields {
                equal((412, owned(&[("cache-control", "no-store"), ("x-application", "x-app")])))
            }
            when accept_encoding_chose_the_file {
                let coding = Coding::Identity;
                to also_varies_by_accept_encoding {
                    equal((412, owned(&[("cache-control", "no-store"), ("vary", "Accept-Encoding"), ("x-application", "x-app")])))
                }
            }
            when accept_encoding_chose_a_precompressed_sibling {
                let coding = Coding::Precompressed(Precompressed::Br);
                to varies_by_accept_encoding_without_its_content_encoding {
                    equal((412, owned(&[("cache-control", "no-store"), ("vary", "Accept-Encoding"), ("x-application", "x-app")])))
                }
            }
        }
        when no_range_is_in_the_file {
            let refusal = FileRefusal::RangeNotSatisfiable { size: 6 };
            to is_a_416_with_its_range_no_store_and_the_application_fields {
                equal((416, owned(&[("cache-control", "no-store"), ("content-range", "bytes */6"), ("x-application", "x-app")])))
            }
            when accept_encoding_chose_the_file {
                let coding = Coding::Identity;
                to also_varies_by_accept_encoding {
                    equal((416, owned(&[("cache-control", "no-store"), ("content-range", "bytes */6"), ("vary", "Accept-Encoding"), ("x-application", "x-app")])))
                }
            }
            when accept_encoding_chose_a_precompressed_sibling {
                let coding = Coding::Precompressed(Precompressed::Br);
                to varies_by_accept_encoding_without_its_content_encoding {
                    equal((416, owned(&[("cache-control", "no-store"), ("content-range", "bytes */6"), ("vary", "Accept-Encoding"), ("x-application", "x-app")])))
                }
            }
        }
        when the_file_cannot_be_read {
            let refusal = FileRefusal::Unreadable;
            to is_a_500_with_no_store_and_the_application_fields {
                equal((500, owned(&[("cache-control", "no-store"), ("x-application", "x-app")])))
            }
            when accept_encoding_chose_the_file {
                let coding = Coding::Identity;
                to also_varies_by_accept_encoding {
                    equal((500, owned(&[("cache-control", "no-store"), ("vary", "Accept-Encoding"), ("x-application", "x-app")])))
                }
            }
            when accept_encoding_chose_a_precompressed_sibling {
                let coding = Coding::Precompressed(Precompressed::Br);
                to varies_by_accept_encoding_without_its_content_encoding {
                    equal((500, owned(&[("cache-control", "no-store"), ("vary", "Accept-Encoding"), ("x-application", "x-app")])))
                }
            }
        }
    }
}

/// What a response carries of the fields that [`freshness_of_a_refusal`]
/// sets.
#[derive(Debug, PartialEq)]
struct Freshness {
    /// The lines of its `Cache-Control`.
    cache_control: Vec<String>,
    /// Whether it has an `Expires`.
    expires: bool,
    /// The lines of its `x-application`.
    application: Vec<String>,
}

/// The [`Freshness`] of the response that [`Reply::finish`] gives for the
/// [`RefusalKind::sample`] of `kind` after parts that set
/// `public, max-age=60` as the value of `cache-control`, a date as the value
/// of `expires` and `x-app` as the value of `x-application`.
fn freshness_of_a_refusal(kind: RefusalKind) -> Freshness {
    let mut parts = ResponseParts::default();
    for (name, value) in [
        ("cache-control", "public, max-age=60"),
        ("expires", "Thu, 01 Jan 2099 00:00:00 GMT"),
        ("x-application", "x-app"),
    ] {
        parts.insert_header(
            HeaderName::from_static(name),
            HeaderValue::from_static(value),
        );
    }
    let request = ntex::web::test::TestRequest::default().to_http_request();
    let response = Reply::refused(kind.sample(), Some(parts)).finish(&request);
    Freshness {
        cache_control: http::field_lines(response.headers(), "cache-control"),
        expires: response.headers().contains_key("expires"),
        application: http::field_lines(response.headers(), "x-application"),
    }
}

/// The variants of [`RefusalKind::ALL`] whose [`freshness_of_a_refusal`] is
/// another than `no-store` alone as `Cache-Control`, no `Expires` and the
/// `x-application` of the parts, each with it.
fn refusals_unlike_no_store() -> Vec<(RefusalKind, Freshness)> {
    let expected = Freshness {
        cache_control: one_line("no-store"),
        expires: false,
        application: one_line("x-app"),
    };
    RefusalKind::ALL
        .iter()
        .copied()
        .map(|kind| (kind, freshness_of_a_refusal(kind)))
        .filter(|(_, found)| *found != expected)
        .collect()
}

lets_expect! {
    expect(refusals_unlike_no_store()) as the_replies_of_the_refusals_after_the_freshness_fields_of_the_application {
        to carry_no_store_in_their_place_and_the_application_field {
            equal(Vec::<(RefusalKind, Freshness)>::new())
        }
    }
}

/// The variants of [`Refusal`](super::super::Refusal) whose
/// [`RefusalKind::sample`], a refusal of a file chosen without
/// `Accept-Encoding` for the variants of a file, gives a response through
/// [`Reply::finish`] that names `Accept-Encoding` in `Vary`.
fn kinds_varied_by_accept_encoding() -> Vec<RefusalKind> {
    let request = ntex::web::test::TestRequest::default().to_http_request();
    RefusalKind::ALL
        .iter()
        .copied()
        .filter(|kind| {
            let response = Reply::refused(kind.sample(), None).finish(&request);
            http::field_members(response.headers(), header::VARY)
                .iter()
                .any(|member| member.eq_ignore_ascii_case("Accept-Encoding"))
        })
        .collect()
}

/// The members of the `Vary` of the response that [`Reply::finish`] gives
/// for [`Refusal::NotAcceptable`](super::super::Refusal::NotAcceptable)
/// after parts that set `Vary` to `context`, when it is set, in the order
/// in which the response sends them.
fn vary_of_a_406(context: Option<&'static str>) -> Vec<String> {
    let mut parts = ResponseParts::default();
    if let Some(context) = context {
        parts.insert_header(header::VARY, HeaderValue::from_static(context));
    }
    let request = ntex::web::test::TestRequest::default().to_http_request();
    let response =
        Reply::refused(super::super::Refusal::NotAcceptable, Some(parts)).finish(&request);
    http::field_members(response.headers(), header::VARY)
}

lets_expect! {
    expect(kinds_varied_by_accept_encoding()) as the_replies_of_the_refusals {
        to name_accept_encoding_in_vary_only_for_a_406 { equal(vec![RefusalKind::NotAcceptable]) }
    }

    expect(vary_of_a_406(context)) as the_vary_of_the_reply_of_a_406 {
        let context = None;

        to names_accept_encoding { equal(vec!["Accept-Encoding".to_owned()]) }

        when the_application_named_accept_encoding {
            let context = Some("Accept-Encoding");
            to names_it_once { equal(vec!["Accept-Encoding".to_owned()]) }
        }

        when the_application_named_accept_encoding_in_lower_case {
            let context = Some("accept-encoding");
            to names_it_once_as_the_application_did { equal(vec!["accept-encoding".to_owned()]) }
        }

        when the_application_named_another_field {
            let context = Some("Origin");
            to names_accept_encoding_after_it { equal(vec!["Origin".to_owned(), "Accept-Encoding".to_owned()]) }
        }

        when the_application_named_every_field {
            let context = Some("*");
            to keeps_the_wildcard_alone { equal(vec!["*".to_owned()]) }
        }
    }
}

/// Parts that set `Vary` to `context`, when it is set.
fn parts_with_vary(context: Option<&'static str>) -> ResponseParts {
    let mut parts = ResponseParts::default();
    if let Some(context) = context {
        parts.insert_header(header::VARY, HeaderValue::from_static(context));
    }
    parts
}

/// The members of the `Vary` of the response that [`Reply::finish`] gives
/// for a page rendered for a request without `Islands-Router`, after parts
/// that set `Vary` to `context`, when it is set, in the order in which the
/// response sends them.
fn vary_of_a_page(context: Option<&'static str>) -> Vec<String> {
    let request = ntex::web::test::TestRequest::default().to_http_request();
    let page = PageBody::of(
        futures::stream::empty(),
        PageSelection::of(&HeaderMap::new()),
    );
    let response = Reply::page(page, parts_with_vary(context)).finish(&request);
    http::field_members(response.headers(), header::VARY)
}

#[cfg(all(test, feature = "islands-router"))]
lets_expect! {
    expect(vary_of_a_page(context)) as the_vary_of_the_reply_of_a_page_with_the_islands_router {
        let context = None;

        to names_islands_router { equal(vec!["Islands-Router".to_owned()]) }

        when the_application_named_islands_router {
            let context = Some("Islands-Router");
            to names_it_once { equal(vec!["Islands-Router".to_owned()]) }
        }

        when the_application_named_islands_router_in_lower_case {
            let context = Some("islands-router");
            to names_it_once_as_the_application_did { equal(vec!["islands-router".to_owned()]) }
        }

        when the_application_named_another_field {
            let context = Some("Origin");
            to names_islands_router_after_it { equal(vec!["Origin".to_owned(), "Islands-Router".to_owned()]) }
        }

        when the_application_named_every_field {
            let context = Some("*");
            to keeps_the_wildcard_alone { equal(vec!["*".to_owned()]) }
        }
    }
}

#[cfg(all(test, not(feature = "islands-router")))]
lets_expect! {
    expect(vary_of_a_page(context)) as the_vary_of_the_reply_of_a_page_without_the_islands_router {
        let context = None;

        to names_no_field { equal(Vec::<String>::new()) }

        when the_application_named_another_field {
            let context = Some("Origin");
            to names_only_that_field { equal(vec!["Origin".to_owned()]) }
        }
    }
}

/// How the response of the chain of a server function reached
/// [`Reply::server_fn`].
#[derive(Clone, Copy, Debug)]
enum Chained {
    /// Without a settlement of its form redirect, as a middleware answers.
    Unsettled,
    /// Settled, without a redirect of `Res::redirect`.
    Settled,
    /// Settled, after `Res::redirect` to a path.
    SettledRedirect,
}

/// The members of the `Vary` of the response that [`Reply::finish`] gives
/// for a `200` that the chain of a server function returned as `chained`
/// says, after parts that set `Vary` to `context`, when it is set, in the
/// order in which the response sends them.
fn vary_of_a_server_fn(chained: Chained, context: Option<&'static str>) -> Vec<String> {
    use server_fn::response::Res;
    let request = ntex::web::test::TestRequest::default().to_http_request();
    let scope = crate::RequestScope::new();
    let mut response = crate::NtexServerResponse::from(HttpResponse::Ok().build());
    if let Chained::SettledRedirect = chained {
        response.redirect("/next");
    }
    let response = response.take();
    drop(scope);
    let settled_for = match chained {
        Chained::Unsettled => None,
        Chained::Settled | Chained::SettledRedirect => Some(&request),
    };
    let output = crate::server_fn::handlers::ChainOutput::of(response, settled_for);
    let response = Reply::server_fn(output, Some(parts_with_vary(context))).finish(&request);
    http::field_members(response.headers(), header::VARY)
}

lets_expect! {
    expect(vary_of_a_server_fn(chained, context)) as the_vary_of_the_reply_of_a_server_function {
        let chained = Chained::Settled;
        let context = None;

        to names_accept { equal(vec!["Accept".to_owned()]) }

        when the_application_named_accept_in_lower_case {
            let context = Some("accept");
            to names_it_once_as_the_application_did { equal(vec!["accept".to_owned()]) }
        }

        when the_application_named_referer {
            let context = Some("Referer");
            to names_accept_after_it { equal(vec!["Referer".to_owned(), "Accept".to_owned()]) }
        }

        when the_application_named_every_field {
            let context = Some("*");
            to keeps_the_wildcard_alone { equal(vec!["*".to_owned()]) }
        }

        when its_form_redirect_was_set {
            let chained = Chained::SettledRedirect;

            to names_accept_and_referer { equal(vec!["Accept".to_owned(), "Referer".to_owned()]) }

            when the_application_named_accept {
                let context = Some("Accept");
                to names_accept_once_and_referer_after_it { equal(vec!["Accept".to_owned(), "Referer".to_owned()]) }
            }

            when the_application_named_another_field {
                let context = Some("Origin");
                to names_accept_and_referer_after_it { equal(vec!["Origin".to_owned(), "Accept".to_owned(), "Referer".to_owned()]) }
            }
        }

        when its_form_redirect_was_not_settled {
            let chained = Chained::Unsettled;

            to names_no_field { equal(Vec::<String>::new()) }

            when the_application_named_another_field {
                let context = Some("Origin");
                to names_only_that_field { equal(vec!["Origin".to_owned()]) }
            }
        }
    }
}

/// A response as [`detached_response`] reads it.
#[derive(Debug, PartialEq)]
struct Detached {
    status: u16,
    /// The number of its header fields.
    fields: usize,
    /// The size of its body.
    body: BodySize,
}

/// The status, the number of header fields and the body size of the
/// response that [`Reply::finish`] gives for [`Reply::detached`].
fn detached_response() -> Detached {
    let request = ntex::web::test::TestRequest::default().to_http_request();
    let response = Reply::detached().finish(&request);
    Detached {
        status: response.status().as_u16(),
        fields: response.headers().len(),
        body: response.body().size(),
    }
}

lets_expect! {
    expect(detached_response()) as the_response_of_a_detached_reply {
        to is_a_200_without_fields_or_body { equal(Detached { status: 200, fields: 0, body: BodySize::Empty }) }
    }
}

/// The members of the `Vary` lines of a response whose lines of `Vary` are
/// `existing`, each appended on its own line, after [`vary`] named
/// [`Selector::AcceptEncoding`] in them. A response without `Vary` cannot
/// tell the check for a member already named from an append, so the
/// contexts that are not the default carry lines. The leaves compare the
/// members in any order: what they check is how many times each member
/// occurs. A member is trimmed of spaces and tabs, and a byte of it that
/// is not UTF-8 reads as U+FFFD.
fn vary_after_naming_accept_encoding(existing: &'static [&'static [u8]]) -> Vec<String> {
    let mut headers = HeaderMap::new();
    for line in existing {
        headers.append(header::VARY, HeaderValue::from_bytes(line).unwrap());
    }
    vary(&mut headers, super::Selector::AcceptEncoding);
    http::field_members(&headers, header::VARY)
}

lets_expect! {
    expect(vary_after_naming_accept_encoding(existing)) as the_vary_of_a_reply_selected_by_accept_encoding {
        let existing: &'static [&'static [u8]] = &[];

        to appends_accept_encoding_once {
            contain_exactly(&["Accept-Encoding"])
        }

        when accept_encoding_is_already_advertised {
            let existing: &'static [&'static [u8]] = &[b"Accept-Encoding"];
            to is_not_duplicated {
                contain_exactly(&["Accept-Encoding"])
            }
        }

        when a_wildcard_vary_is_present {
            let existing: &'static [&'static [u8]] = &[b"*"];
            to leaves_the_wildcard_untouched {
                contain_exactly(&["*"])
            }
        }

        // The dedup is case-insensitive and scans every comma-separated
        // token, so neither a lowercase value nor `Accept-Encoding` buried
        // in a list gets a duplicate appended.
        when accept_encoding_is_already_advertised_in_lowercase {
            let existing: &'static [&'static [u8]] = &[b"accept-encoding"];
            to is_not_duplicated_case_insensitively {
                contain_exactly(&["accept-encoding"])
            }
        }

        when accept_encoding_is_one_token_in_a_comma_list {
            let existing: &'static [&'static [u8]] = &[b"Origin, Accept-Encoding"];
            to is_not_duplicated_within_the_list {
                contain_exactly(&["Origin", "Accept-Encoding"])
            }
        }

        // An empty existing Vary value is a distinct no-type-domain
        // state: an already-set-but-vacuous header some middleware might
        // leave behind. It contributes no dedup-relevant token, so the
        // append still happens — asserted as an exact two-element
        // result (not just "contains Accept-Encoding"), pinning that the
        // empty split token is preserved rather than silently dropped.
        when the_existing_vary_value_is_empty {
            let existing: &'static [&'static [u8]] = &[b""];
            to still_appends_accept_encoding {
                contain_exactly(&["", "Accept-Encoding"])
            }
        }

        when the_existing_vary_value_is_whitespace_only {
            let existing: &'static [&'static [u8]] = &[b"   "];
            to still_appends_accept_encoding {
                contain_exactly(&["", "Accept-Encoding"])
            }
        }

        // Two separately-appended Vary header LINES (as multiple
        // middlewares calling `.append` would produce), not one
        // comma-joined value — exercises `get_all`'s iteration across
        // distinct header instances rather than just `split(',')`
        // within a single line.
        when accept_encoding_is_already_advertised_on_a_separate_vary_line {
            let existing: &'static [&'static [u8]] = &[b"Origin", b"Accept-Encoding"];
            to is_not_duplicated_across_lines {
                contain_exactly(&["Origin", "Accept-Encoding"])
            }
        }

        when a_line_has_a_character_outside_ascii {
            let existing: &'static [&'static [u8]] = &[b"accept-encoding\xc2\xa0"];
            to still_appends_accept_encoding {
                contain_exactly(&["accept-encoding\u{a0}", "Accept-Encoding"])
            }
            when the_line_is_a_wildcard {
                let existing: &'static [&'static [u8]] = &[b"*\xc2\xa0"];
                to still_appends_accept_encoding {
                    contain_exactly(&["*\u{a0}", "Accept-Encoding"])
                }
            }
        }

        when a_line_is_not_utf_8 {
            let existing: &'static [&'static [u8]] = &[b"*\xff"];
            to still_appends_accept_encoding {
                contain_exactly(&["*\u{fffd}", "Accept-Encoding"])
            }
        }
    }
}

/// The `Vary` lines of a response before [`vary`] names a [`Selector`] in
/// them.
#[derive(Clone, Copy, Debug)]
enum Lines {
    /// No line.
    None,
    /// One line with the name of the selector in lower case.
    ItsNameInLowerCase,
    /// One line `*`.
    Wildcard,
    /// One line `Origin`.
    AnotherField,
}

/// Each [`Selector`], with its name as [`vary`] writes it and in lower
/// case.
const SELECTOR_NAMES: [(super::Selector, &str, &str); 4] = [
    (
        super::Selector::AcceptEncoding,
        "Accept-Encoding",
        "accept-encoding",
    ),
    (
        super::Selector::IslandsRouter,
        "Islands-Router",
        "islands-router",
    ),
    (super::Selector::Accept, "Accept", "accept"),
    (super::Selector::Referer, "Referer", "referer"),
];

/// For each [`Selector`], in the order of the declaration, the members of
/// the `Vary` of a response whose `Vary` lines are `lines` after [`vary`]
/// named that selector in them.
fn vary_after_naming_each_selector(lines: Lines) -> Vec<(super::Selector, Vec<String>)> {
    super::Selector::ALL
        .iter()
        .map(|&selector| {
            let (_, _, lower) = SELECTOR_NAMES
                .iter()
                .find(|(named, _, _)| *named == selector)
                .expect("a name for each selector");
            let mut headers = HeaderMap::new();
            let line = match lines {
                Lines::None => None,
                Lines::ItsNameInLowerCase => Some(*lower),
                Lines::Wildcard => Some("*"),
                Lines::AnotherField => Some("Origin"),
            };
            if let Some(line) = line {
                headers.append(header::VARY, HeaderValue::from_static(line));
            }
            vary(&mut headers, selector);
            (selector, http::field_members(&headers, header::VARY))
        })
        .collect()
}

/// The members of a `Vary` by the name of a [`Selector`].
#[derive(Clone, Copy, Debug)]
enum Members {
    /// Its name as [`vary`] writes it.
    Name,
    /// Its name in lower case.
    LowerCase,
    /// `*`.
    Wildcard,
    /// `Origin`, then its name as [`vary`] writes it.
    OriginThenName,
}

/// For each row of [`SELECTOR_NAMES`], its selector with `members`.
fn for_each_selector(members: Members) -> Vec<(super::Selector, Vec<String>)> {
    SELECTOR_NAMES
        .iter()
        .map(|&(selector, name, lower)| {
            let members: &[&str] = match members {
                Members::Name => &[name],
                Members::LowerCase => &[lower],
                Members::Wildcard => &["*"],
                Members::OriginThenName => &["Origin", name],
            };
            (
                selector,
                members.iter().map(|member| (*member).to_owned()).collect(),
            )
        })
        .collect()
}

lets_expect! {
    expect(vary_after_naming_each_selector(lines)) as the_vary_of_a_reply_named_by_each_selector {
        let lines = Lines::None;

        to names_the_selector { equal(for_each_selector(Members::Name)) }

        when the_selector_is_named_in_lower_case {
            let lines = Lines::ItsNameInLowerCase;
            to keeps_that_name_alone { equal(for_each_selector(Members::LowerCase)) }
        }

        when a_wildcard_vary_is_present {
            let lines = Lines::Wildcard;
            to keeps_the_wildcard_alone { equal(for_each_selector(Members::Wildcard)) }
        }

        when another_field_is_named {
            let lines = Lines::AnotherField;
            to names_the_selector_after_it { equal(for_each_selector(Members::OriginThenName)) }
        }
    }
}

/// The body that [`Reply::finish`] hands to ntex: the body without content
/// that it put in place of the body of the response, or another body with
/// its size.
#[derive(Debug, PartialEq)]
enum Handed {
    /// `ResponseBody::Other(Body::None)`.
    None,
    /// `ResponseBody::Other(Body::Empty)`.
    Empty,
    /// Another body, with its size.
    Other(BodySize),
}

/// `body` as a [`Handed`].
fn handed(body: &ResponseBody<Body>) -> Handed {
    match body {
        ResponseBody::Other(Body::None) => Handed::None,
        ResponseBody::Other(Body::Empty) => Handed::Empty,
        body => Handed::Other(body.size()),
    }
}

/// What [`Reply::finish`] makes of a page.
#[derive(Debug, PartialEq)]
struct Finished {
    /// The status of the response.
    status: u16,
    /// The body that it hands to ntex.
    body: Handed,
    /// The polls of the HTML of the page.
    polls: usize,
    /// The [`Marker`] under which the HTML of the page was dropped by the
    /// time `finish` returned; `None` while it is not dropped.
    dropped_in: Option<u8>,
}

/// Finishes, for GET, a reply of a page owned by a life whose root Owner
/// provides `Marker(42)` and whose HTML a [`Producer`] yields, after the
/// application set the status `status`, when it is set.
async fn finished_page(status: Option<u16>) -> Finished {
    let life = crate::owner::Life::root(crate::owner::Tasks::Run, None, None);
    life.enter(|| provide_context(Marker(42)))
        .expect("the life runs");
    let polls = Rc::new(Cell::new(0));
    let dropped = Rc::new(RefCell::new(None));
    let body = PageBody::of(
        Producer {
            polls: polls.clone(),
            dropped: dropped.clone(),
        },
        PageSelection::of(&HeaderMap::new()),
    );
    let parts = ResponseParts {
        status: status.map(|status| StatusCode::from_u16(status).unwrap()),
        ..Default::default()
    };
    let request = ntex::web::test::TestRequest::default().to_http_request();
    let response = Reply::page(body, parts).owned_by(life).finish(&request);
    let finished = Finished {
        status: response.status().as_u16(),
        body: handed(response.body()),
        polls: polls.get(),
        dropped_in: *dropped.borrow(),
    };
    drop(response);
    finished
}

/// The status and the body that [`Reply::finish`] hands to ntex for the six
/// bytes `abcdef` of a file chosen as `coding` says, which
/// [`serve`](crate::files::serve) evaluates after the application set the
/// status `status`, for a GET with `If-None-Match:
/// if_none_match`, when it is set. A file of
/// [`Coding::Precompressed`] is opened with its coding, as the files of a
/// precompressed sibling are.
fn finished_file(
    status: u16,
    coding: Coding,
    if_none_match: Option<&'static str>,
) -> (u16, Handed) {
    let root = crate::tests::support::root::TempRoot::new("finished_file");
    let path = root.join("page.html");
    std::fs::write(&path, "abcdef").unwrap();
    let file = crate::representation::Representation::of_file(
        crate::fs_boundary::Opened::of(std::fs::File::open(&path).unwrap()),
        &path,
        coding,
    )
    .unwrap();
    let mut request = ntex::web::test::TestRequest::default();
    if let Some(if_none_match) = if_none_match {
        request = request.header(header::IF_NONE_MATCH, if_none_match);
    }
    let request = request.to_http_request();
    let parts = ResponseParts {
        status: Some(StatusCode::from_u16(status).unwrap()),
        ..Default::default()
    };
    let response = crate::files::serve(file, &request, Some(parts)).finish(&request);
    (response.status().as_u16(), handed(response.body()))
}

/// The status and the body that [`Reply::finish`] hands to ntex for the
/// [`RefusalKind::sample`] of `kind`.
fn finished_refusal(kind: RefusalKind) -> (u16, Handed) {
    let request = ntex::web::test::TestRequest::default().to_http_request();
    let response = Reply::refused(kind.sample(), None).finish(&request);
    (response.status().as_u16(), handed(response.body()))
}

/// The status and the header fields, sorted by name, of the response that
/// [`Reply::finish`] makes, for a page that the application wrote, of parts
/// that set the status `status` and `x-app` as the value of `etag`,
/// `content-language`, `cache-control` and `x-application`.
fn finished_with_fields(status: u16) -> (u16, Vec<(String, String)>) {
    let names = ["etag", "content-language", "cache-control", "x-application"];
    let mut parts = ResponseParts {
        status: Some(StatusCode::from_u16(status).unwrap()),
        ..Default::default()
    };
    for name in names {
        parts.insert_header(
            HeaderName::from_static(name),
            HeaderValue::from_static("x-app"),
        );
    }
    let request = ntex::web::test::TestRequest::default().to_http_request();
    let page = PageBody::of(
        futures::stream::empty(),
        PageSelection::of(&HeaderMap::new()),
    );
    let response = Reply::page(page, parts).finish(&request);
    let fields = http::fields(response.headers());
    (response.status().as_u16(), fields)
}

lets_expect! {
    expect(crate::tests::support::runtime::run(move || finished_page(status))) as a_page_of_a_life {
        let status = None;

        to is_handed_to_ntex_as_its_stream_unpolled_and_alive {
            equal(Finished { status: 200, body: Handed::Other(BodySize::Stream), polls: 0, dropped_in: None })
        }

        when the_application_set_another_status_with_content {
            let status = Some(404);
            to is_handed_to_ntex_as_its_stream_unpolled_and_alive {
                equal(Finished { status: 404, body: Handed::Other(BodySize::Stream), polls: 0, dropped_in: None })
            }
        }
        when the_application_set_204 {
            let status = Some(204);
            to is_sent_without_content_and_its_html_is_dropped_unpolled_in_its_life {
                equal(Finished { status: 204, body: Handed::None, polls: 0, dropped_in: Some(42) })
            }
        }
        when the_application_set_304 {
            let status = Some(304);
            to is_sent_without_content_and_its_html_is_dropped_unpolled_in_its_life {
                equal(Finished { status: 304, body: Handed::None, polls: 0, dropped_in: Some(42) })
            }
        }
        when the_application_set_205 {
            let status = Some(205);
            to is_sent_with_empty_content_and_its_html_is_dropped_unpolled_in_its_life {
                equal(Finished { status: 205, body: Handed::Empty, polls: 0, dropped_in: Some(42) })
            }
        }
        when the_application_set_100 {
            let status = Some(100);
            to is_answered_with_an_empty_500_and_its_html_is_dropped_unpolled_in_its_life {
                equal(Finished { status: 500, body: Handed::Empty, polls: 0, dropped_in: Some(42) })
            }
        }
        when the_application_set_101 {
            let status = Some(101);
            to is_answered_with_an_empty_500_and_its_html_is_dropped_unpolled_in_its_life {
                equal(Finished { status: 500, body: Handed::Empty, polls: 0, dropped_in: Some(42) })
            }
        }
        when the_application_set_103 {
            let status = Some(103);
            to is_answered_with_an_empty_500_and_its_html_is_dropped_unpolled_in_its_life {
                equal(Finished { status: 500, body: Handed::Empty, polls: 0, dropped_in: Some(42) })
            }
        }
    }

    expect(finished_with_fields(status)) as the_fields_of_the_application {
        when the_application_set_an_informational_status {
            let status = 103;
            to join_the_500_in_its_place_as_they_join_a_refusal {
                equal((500, owned(&[("cache-control", "no-store"), ("x-application", "x-app")])))
            }
        }
    }

    expect(finished_file(status, coding, if_none_match)) as a_stored_file {
        let status = 200;
        let coding = Coding::NotNegotiated;
        let if_none_match = None;

        to is_handed_to_ntex_with_its_size { equal((200, Handed::Other(BodySize::Sized(6)))) }

        when the_copy_of_the_client_is_current {
            let if_none_match = Some("*");
            to is_a_304_without_content { equal((304, Handed::None)) }

            when the_file_is_a_gzip_sibling {
                let coding = Coding::Precompressed(Precompressed::Gzip);
                to is_a_304_without_content { equal((304, Handed::None)) }
            }
        }
        when the_page_of_the_file_set_204 {
            let status = 204;
            to is_a_204_without_content { equal((204, Handed::None)) }
        }
        when the_page_of_the_file_set_304 {
            let status = 304;
            to is_a_304_without_content { equal((304, Handed::None)) }
        }
        when the_page_of_the_file_set_205 {
            let status = 205;
            to is_a_205_with_empty_content { equal((205, Handed::Empty)) }
        }
        when the_page_of_the_file_set_an_informational_status {
            let status = 103;
            to is_answered_with_an_empty_500 { equal((500, Handed::Empty)) }
        }
    }

    expect(finished_refusal(kind)) as a_refusal {
        when its_response_has_no_body {
            let kind = RefusalKind::NotFound;
            to is_handed_to_ntex_as_an_empty_body { equal((404, Handed::Empty)) }
        }
        when its_response_has_a_body {
            let kind = RefusalKind::UnsupportedSsrMode;
            to is_handed_to_ntex_with_its_size { equal((500, Handed::Other(BodySize::Sized(37)))) }
        }
    }
}

/// What happens to the life of a reply before [`Reply::finish`] hands that
/// life to [`Life::attach`](crate::owner::Life::attach).
#[derive(Clone, Copy)]
enum BeforeTheFinish {
    /// Nothing: the life runs.
    TheLifeRuns,
    /// A panic of application code in the life stopped it.
    APanicStopsTheLife,
    /// The request scope of the life closed.
    TheScopeOfTheLifeCloses,
}

/// The status of the response that [`Reply::finish`] gives for a page
/// owned by a life of a request scope, after the life went as `before`
/// says, to a request whose application registers a `PanicResponse` that
/// answers `418`.
fn status_of_a_finished_reply(before: BeforeTheFinish) -> u16 {
    let scope = crate::RequestScope::new();
    let life = crate::owner::Life::root(crate::owner::Tasks::Run, None, Some(scope.lives()));
    match before {
        BeforeTheFinish::TheLifeRuns => {}
        BeforeTheFinish::APanicStopsTheLife => {
            let _ = life.enter(|| std::panic::resume_unwind(Box::new("the application fails")));
        }
        BeforeTheFinish::TheScopeOfTheLifeCloses => drop(scope),
    }
    let request = ntex::web::test::TestRequest::default()
        .app_value(crate::PanicResponse::new(|_| {
            HttpResponse::builder(StatusCode::IM_A_TEAPOT).build()
        }))
        .to_http_request();
    let body = PageBody::of(
        futures::stream::empty::<std::io::Result<Bytes>>(),
        PageSelection::of(&HeaderMap::new()),
    );
    Reply::page(body, ResponseParts::default())
        .owned_by(life)
        .finish(&request)
        .status()
        .as_u16()
}

lets_expect! {
    expect(status_of_a_finished_reply(before)) as the_response_of_a_reply_whose_life_is_attached {
        let before = BeforeTheFinish::TheLifeRuns;
        to is_the_response_of_the_reply { equal(200) }
        when a_panic_of_application_code_stopped_its_life {
            let before = BeforeTheFinish::APanicStopsTheLife;
            to is_the_panic_response_of_the_application { equal(418) }
        }
        when the_request_scope_of_its_life_closed {
            let before = BeforeTheFinish::TheScopeOfTheLifeCloses;
            to is_the_500_of_a_missing_request_scope { equal(500) }
        }
    }
}

/// What [`without_content`] gives for a status and a size.
#[derive(Debug, PartialEq)]
struct WithoutContent {
    status: u16,
    size: BodySize,
    /// The size of the body that it gives, if it gives one.
    given: Option<BodySize>,
}

/// For each status of `200`, `404`, `204`, `205` and `304`, in this order,
/// and each size of `None`, `Empty`, `Sized(3)` and `Stream`, in this order,
/// what [`without_content`] gives for them.
fn bodies_without_content() -> Vec<WithoutContent> {
    [200, 404, 204, 205, 304]
        .into_iter()
        .flat_map(|status| {
            [
                BodySize::None,
                BodySize::Empty,
                BodySize::Sized(3),
                BodySize::Stream,
            ]
            .map(|size| {
                let body = without_content(StatusCode::from_u16(status).unwrap(), size);
                WithoutContent {
                    status,
                    size,
                    given: body.map(|body| body.size()),
                }
            })
        })
        .collect()
}

lets_expect! {
    expect(bodies_without_content()) as the_body_without_content_of_a_response {
        to follows_its_status_and_otherwise_a_size_without_bytes {
            equal(vec![
                WithoutContent { status: 200, size: BodySize::None, given: Some(BodySize::None) },
                WithoutContent { status: 200, size: BodySize::Empty, given: Some(BodySize::Empty) },
                WithoutContent { status: 200, size: BodySize::Sized(3), given: None },
                WithoutContent { status: 200, size: BodySize::Stream, given: None },
                WithoutContent { status: 404, size: BodySize::None, given: Some(BodySize::None) },
                WithoutContent { status: 404, size: BodySize::Empty, given: Some(BodySize::Empty) },
                WithoutContent { status: 404, size: BodySize::Sized(3), given: None },
                WithoutContent { status: 404, size: BodySize::Stream, given: None },
                WithoutContent { status: 204, size: BodySize::None, given: Some(BodySize::None) },
                WithoutContent { status: 204, size: BodySize::Empty, given: Some(BodySize::None) },
                WithoutContent { status: 204, size: BodySize::Sized(3), given: Some(BodySize::None) },
                WithoutContent { status: 204, size: BodySize::Stream, given: Some(BodySize::None) },
                WithoutContent { status: 205, size: BodySize::None, given: Some(BodySize::Empty) },
                WithoutContent { status: 205, size: BodySize::Empty, given: Some(BodySize::Empty) },
                WithoutContent { status: 205, size: BodySize::Sized(3), given: Some(BodySize::Empty) },
                WithoutContent { status: 205, size: BodySize::Stream, given: Some(BodySize::Empty) },
                WithoutContent { status: 304, size: BodySize::None, given: Some(BodySize::None) },
                WithoutContent { status: 304, size: BodySize::Empty, given: Some(BodySize::None) },
                WithoutContent { status: 304, size: BodySize::Sized(3), given: Some(BodySize::None) },
                WithoutContent { status: 304, size: BodySize::Stream, given: Some(BodySize::None) },
            ])
        }
    }
}

/// The body of a response that [`framing_handed_to_ntex`] and
/// [`body_handed_out`] hand out, by its size.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SizeOfTheBody {
    None,
    Empty,
    Sized,
    Stream,
}

/// The framing lines that the head of a response carries before it is
/// handed out: `transfer-encoding: chunked`, `content-length: 3`, both or
/// neither.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FramingLines {
    Both,
    TransferEncoding,
    ContentLength,
    Neither,
}

/// Whether the head of a response allows ntex to frame a streamed body in
/// chunks before it is handed out, as `ResponseHead::no_chunking` sets it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Chunking {
    Allowed,
    TurnedOff,
}

/// Who hands a response out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HandedOutBy {
    /// [`sent`], the exit of [`Reply::finish`].
    Handler,
    /// The service of [`FramedBySpec`] that `get_server_fn_service`
    /// returns, whose middleware answers with the response.
    Service,
}

thread_local! {
    /// The response with which [`AnswersWithThePrepared`] answers.
    static PREPARED: RefCell<Option<HttpResponse>> = const { RefCell::new(None) };
}

#[server(
    name = FramedBySpec,
    prefix = "/reply_specs",
    endpoint = "framed",
    server = crate::NtexServerFnBackend
)]
#[middleware(AnswersWithThePrepared)]
async fn framed_by_spec() -> Result<(), ServerFnError> {
    Ok(())
}

/// A server-function middleware that answers with the response in
/// [`PREPARED`], without running the function that it wraps.
struct AnswersWithThePrepared;

impl server_fn::middleware::Layer<crate::NtexRequest, crate::NtexServerResponse>
    for AnswersWithThePrepared
{
    fn layer(
        &self,
        inner: server_fn::middleware::BoxedService<crate::NtexRequest, crate::NtexServerResponse>,
    ) -> server_fn::middleware::BoxedService<crate::NtexRequest, crate::NtexServerResponse> {
        server_fn::middleware::BoxedService::new(inner.ser, AnswersWithThePrepared)
    }
}

impl server_fn::middleware::Service<crate::NtexRequest, crate::NtexServerResponse>
    for AnswersWithThePrepared
{
    fn run(
        &mut self,
        _: crate::NtexRequest,
        _: fn(server_fn::error::ServerFnErrorErr) -> bytes::Bytes,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = crate::NtexServerResponse> + Send>>
    {
        let response = PREPARED
            .with(|prepared| prepared.borrow_mut().take())
            .expect("the leaf prepares the response");
        let response = crate::NtexServerResponse::from(response);
        Box::pin(async move { response })
    }
}

/// A response with `status`, whose body has the size of `body`, three bytes
/// `abc` when it has content, and whose head carries `lines` and allows
/// chunks as `chunking` says.
fn prepared(
    status: u16,
    body: SizeOfTheBody,
    lines: FramingLines,
    chunking: Chunking,
) -> HttpResponse {
    let body = match body {
        SizeOfTheBody::None => Body::None,
        SizeOfTheBody::Empty => Body::Empty,
        SizeOfTheBody::Sized => Body::from(Bytes::from_static(b"abc")),
        SizeOfTheBody::Stream => Body::from_message(OneBody(Some(Ok(Bytes::from_static(b"abc"))))),
    };
    let mut response = HttpResponse::builder(StatusCode::from_u16(status).unwrap());
    if matches!(lines, FramingLines::Both | FramingLines::TransferEncoding) {
        response.header(header::TRANSFER_ENCODING, "chunked");
    }
    if matches!(lines, FramingLines::Both | FramingLines::ContentLength) {
        response.header(header::CONTENT_LENGTH, "3");
    }
    if chunking == Chunking::TurnedOff {
        response.no_chunking();
    }
    response.body(body)
}

/// `response` as `producer` hands it out for `request`.
async fn handed_out(
    producer: HandedOutBy,
    request: HttpRequest,
    response: HttpResponse,
) -> HttpResponse {
    match producer {
        HandedOutBy::Handler => sent(&request, response),
        HandedOutBy::Service => {
            PREPARED.with(|prepared| *prepared.borrow_mut() = Some(response));
            let mut service = crate::get_server_fn_service(
                <FramedBySpec as server_fn::ServerFn>::PATH,
                &ntex::http::Method::POST,
            )
            .expect("the function is registered");
            service
                .run(crate::NtexRequest::from((
                    request,
                    ntex::http::Payload::None,
                )))
                .await
                .take()
        }
    }
}

/// The framing that the head of a response tells ntex, as it is handed
/// out.
#[derive(Debug, PartialEq, Eq)]
struct HeadFraming {
    /// Whether ntex may frame a streamed body in chunks.
    chunked: bool,
    /// Whether the head closes the connection after the response.
    closes: bool,
    /// The names of the framing lines that the head carries.
    lines: Vec<&'static str>,
}

/// The [`HeadFraming`] of the response that `producer` hands out for a GET
/// of `version`, from the [`prepared`] response of `status`, `body`, `lines`
/// and `chunking`.
///
/// The lines are varied for a streamed body alone: the head that is handed
/// out keeps none of them whatever the size of the body, and the HTTP/1
/// encoder of ntex 4.13 writes them only for a streamed body that it does
/// not chunk. A request of HTTP/1.0 is left out: the version of a request
/// does not reach `frame`, so it gets the head of HTTP/1.1.
fn framing_handed_to_ntex(
    producer: HandedOutBy,
    version: Version,
    body: SizeOfTheBody,
    lines: FramingLines,
    status: u16,
    chunking: Chunking,
) -> HeadFraming {
    crate::tests::support::runtime::run(move || async move {
        let request = ntex::web::test::TestRequest::default()
            .version(version)
            .to_http_request();
        let response = handed_out(producer, request, prepared(status, body, lines, chunking)).await;
        let head = response.head();
        HeadFraming {
            chunked: head.chunked(),
            closes: head.connection_type() == ntex::http::ConnectionType::Close,
            lines: ["transfer-encoding", "content-length"]
                .into_iter()
                .filter(|&name| head.headers.contains_key(name))
                .collect(),
        }
    })
}

/// The framing of a head that leaves the framing to ntex: chunks for a
/// streamed body, the connection kept, and no framing line of its own.
fn left_to_ntex() -> HeadFraming {
    HeadFraming {
        chunked: true,
        closes: false,
        lines: vec![],
    }
}

/// The framing of a head that leaves to ntex the framing of a body with a size,
/// or of a streamed body whose status is informational or one without content,
/// and keeps chunked coding turned off as the application built it: no chunks,
/// the connection kept, and no framing line of its own.
fn left_to_ntex_with_chunks_turned_off() -> HeadFraming {
    HeadFraming {
        chunked: false,
        closes: false,
        lines: vec![],
    }
}

/// The statuses of a response by the class of its content: `200`, `302`
/// and `500`, with content; `101` and `103`, informational (RFC 9110,
/// section 15.2); and `204`, `205` and `304`, without content (RFC 9110,
/// sections 6.4.1, 15.3.6 and 15.4.5).
const STATUSES_BY_CONTENT: [u16; 8] = [200, 302, 500, 101, 103, 204, 205, 304];

/// For each status of [`STATUSES_BY_CONTENT`], in its order, that status
/// and the [`HeadFraming`] of [`framing_handed_to_ntex`] for `producer`,
/// `version` and `chunking`, a streamed body and both framing lines.
fn framing_by_status(
    producer: HandedOutBy,
    version: Version,
    chunking: Chunking,
) -> Vec<(u16, HeadFraming)> {
    STATUSES_BY_CONTENT
        .into_iter()
        .map(|status| {
            let framing = framing_handed_to_ntex(
                producer,
                version,
                SizeOfTheBody::Stream,
                FramingLines::Both,
                status,
                chunking,
            );
            (status, framing)
        })
        .collect()
}

/// The size of the body of the response that `producer` hands out for a
/// request of HTTP/1.1 with `method`, from the [`prepared`] response with
/// the status `200`, `body` and no framing line, and the chunks of that
/// body, read to its end, as text.
fn body_handed_out(
    producer: HandedOutBy,
    method: Method,
    body: SizeOfTheBody,
) -> (BodySize, String) {
    crate::tests::support::runtime::run(move || async move {
        let request = ntex::web::test::TestRequest::default()
            .method(method)
            .to_http_request();
        let mut response = handed_out(
            producer,
            request,
            prepared(200, body, FramingLines::Neither, Chunking::Allowed),
        )
        .await;
        let mut body = response.take_body();
        let size = body.size();
        let mut read = Vec::new();
        while let Some(chunk) = poll_fn(|cx| body.poll_next_chunk(cx)).await {
            read.extend_from_slice(&chunk.expect("the body yields its chunks"));
        }
        (size, String::from_utf8(read).expect("the chunks are text"))
    })
}

lets_expect! {
    expect(framing_handed_to_ntex(producer, version, body, lines, status, chunking)) as the_framing_of_a_response_handed_to_ntex {
        let producer = HandedOutBy::Handler;
        let version = Version::HTTP_11;
        let body = SizeOfTheBody::Stream;
        let lines = FramingLines::Both;
        let status = 200;
        let chunking = Chunking::Allowed;

        to is_left_to_ntex { equal(left_to_ntex()) }
        when the_head_carries_only_transfer_encoding {
            let lines = FramingLines::TransferEncoding;
            to is_left_to_ntex { equal(left_to_ntex()) }
        }
        when the_head_carries_only_content_length {
            let lines = FramingLines::ContentLength;
            to is_left_to_ntex { equal(left_to_ntex()) }
        }
        when the_head_carries_no_framing_line {
            let lines = FramingLines::Neither;
            to is_left_to_ntex { equal(left_to_ntex()) }
        }
        when the_body_has_a_length {
            let body = SizeOfTheBody::Sized;
            to is_left_to_ntex { equal(left_to_ntex()) }
        }
        when the_body_is_empty {
            let body = SizeOfTheBody::Empty;
            to is_left_to_ntex { equal(left_to_ntex()) }
        }
        when there_is_no_body {
            let body = SizeOfTheBody::None;
            to is_left_to_ntex { equal(left_to_ntex()) }
        }
        when the_application_turned_chunks_off {
            let chunking = Chunking::TurnedOff;
            to is_left_to_ntex { equal(left_to_ntex()) }
            when the_head_carries_only_transfer_encoding {
                let lines = FramingLines::TransferEncoding;
                to is_left_to_ntex { equal(left_to_ntex()) }
            }
            when the_head_carries_only_content_length {
                let lines = FramingLines::ContentLength;
                to is_left_to_ntex { equal(left_to_ntex()) }
            }
            when the_head_carries_no_framing_line {
                let lines = FramingLines::Neither;
                to is_left_to_ntex { equal(left_to_ntex()) }
            }
            when the_body_has_a_length {
                let body = SizeOfTheBody::Sized;
                to keeps_chunks_turned_off { equal(left_to_ntex_with_chunks_turned_off()) }
            }
            when the_body_is_empty {
                let body = SizeOfTheBody::Empty;
                to keeps_chunks_turned_off { equal(left_to_ntex_with_chunks_turned_off()) }
            }
            when there_is_no_body {
                let body = SizeOfTheBody::None;
                to keeps_chunks_turned_off { equal(left_to_ntex_with_chunks_turned_off()) }
            }
        }
        when the_request_is_http_2 {
            let version = Version::HTTP_2;
            to is_left_to_ntex { equal(left_to_ntex()) }
            when the_body_has_a_length {
                let body = SizeOfTheBody::Sized;
                to is_left_to_ntex { equal(left_to_ntex()) }
            }
            when the_application_turned_chunks_off {
                let chunking = Chunking::TurnedOff;
                to is_left_to_ntex { equal(left_to_ntex()) }
                when the_head_carries_only_transfer_encoding {
                    let lines = FramingLines::TransferEncoding;
                    to is_left_to_ntex { equal(left_to_ntex()) }
                }
                when the_head_carries_only_content_length {
                    let lines = FramingLines::ContentLength;
                    to is_left_to_ntex { equal(left_to_ntex()) }
                }
                when the_head_carries_no_framing_line {
                    let lines = FramingLines::Neither;
                    to is_left_to_ntex { equal(left_to_ntex()) }
                }
                when the_body_has_a_length {
                    let body = SizeOfTheBody::Sized;
                    to keeps_chunks_turned_off { equal(left_to_ntex_with_chunks_turned_off()) }
                }
                when the_body_is_empty {
                    let body = SizeOfTheBody::Empty;
                    to keeps_chunks_turned_off { equal(left_to_ntex_with_chunks_turned_off()) }
                }
                when there_is_no_body {
                    let body = SizeOfTheBody::None;
                    to keeps_chunks_turned_off { equal(left_to_ntex_with_chunks_turned_off()) }
                }
            }
        }
        when it_is_the_response_of_the_service_of_a_server_function {
            let producer = HandedOutBy::Service;

            to is_left_to_ntex { equal(left_to_ntex()) }
            when the_head_carries_only_transfer_encoding {
                let lines = FramingLines::TransferEncoding;
                to is_left_to_ntex { equal(left_to_ntex()) }
            }
            when the_head_carries_only_content_length {
                let lines = FramingLines::ContentLength;
                to is_left_to_ntex { equal(left_to_ntex()) }
            }
            when the_head_carries_no_framing_line {
                let lines = FramingLines::Neither;
                to is_left_to_ntex { equal(left_to_ntex()) }
            }
            when the_body_has_a_length {
                let body = SizeOfTheBody::Sized;
                to is_left_to_ntex { equal(left_to_ntex()) }
            }
            when the_body_is_empty {
                let body = SizeOfTheBody::Empty;
                to is_left_to_ntex { equal(left_to_ntex()) }
            }
            when there_is_no_body {
                let body = SizeOfTheBody::None;
                to is_left_to_ntex { equal(left_to_ntex()) }
            }
            when the_application_turned_chunks_off {
                let chunking = Chunking::TurnedOff;
                to is_left_to_ntex { equal(left_to_ntex()) }
                when the_head_carries_only_transfer_encoding {
                    let lines = FramingLines::TransferEncoding;
                    to is_left_to_ntex { equal(left_to_ntex()) }
                }
                when the_head_carries_only_content_length {
                    let lines = FramingLines::ContentLength;
                    to is_left_to_ntex { equal(left_to_ntex()) }
                }
                when the_head_carries_no_framing_line {
                    let lines = FramingLines::Neither;
                    to is_left_to_ntex { equal(left_to_ntex()) }
                }
                when the_body_has_a_length {
                    let body = SizeOfTheBody::Sized;
                    to keeps_chunks_turned_off { equal(left_to_ntex_with_chunks_turned_off()) }
                }
                when the_body_is_empty {
                    let body = SizeOfTheBody::Empty;
                    to keeps_chunks_turned_off { equal(left_to_ntex_with_chunks_turned_off()) }
                }
                when there_is_no_body {
                    let body = SizeOfTheBody::None;
                    to keeps_chunks_turned_off { equal(left_to_ntex_with_chunks_turned_off()) }
                }
            }
            when the_request_is_http_2 {
                let version = Version::HTTP_2;
                to is_left_to_ntex { equal(left_to_ntex()) }
                when the_body_has_a_length {
                    let body = SizeOfTheBody::Sized;
                    to is_left_to_ntex { equal(left_to_ntex()) }
                }
                when the_application_turned_chunks_off {
                    let chunking = Chunking::TurnedOff;
                    to is_left_to_ntex { equal(left_to_ntex()) }
                    when the_head_carries_only_transfer_encoding {
                        let lines = FramingLines::TransferEncoding;
                        to is_left_to_ntex { equal(left_to_ntex()) }
                    }
                    when the_head_carries_only_content_length {
                        let lines = FramingLines::ContentLength;
                        to is_left_to_ntex { equal(left_to_ntex()) }
                    }
                    when the_head_carries_no_framing_line {
                        let lines = FramingLines::Neither;
                        to is_left_to_ntex { equal(left_to_ntex()) }
                    }
                    when the_body_has_a_length {
                        let body = SizeOfTheBody::Sized;
                        to keeps_chunks_turned_off { equal(left_to_ntex_with_chunks_turned_off()) }
                    }
                    when the_body_is_empty {
                        let body = SizeOfTheBody::Empty;
                        to keeps_chunks_turned_off { equal(left_to_ntex_with_chunks_turned_off()) }
                    }
                    when there_is_no_body {
                        let body = SizeOfTheBody::None;
                        to keeps_chunks_turned_off { equal(left_to_ntex_with_chunks_turned_off()) }
                    }
                }
            }
        }
    }

    expect(framing_by_status(producer, version, chunking)) as the_framing_of_a_streamed_response_handed_to_ntex_by_its_status {
        let producer = HandedOutBy::Handler;
        let version = Version::HTTP_11;
        let chunking = Chunking::Allowed;

        to keeps_chunks_on {
            equal(vec![
                (200, left_to_ntex()),
                (302, left_to_ntex()),
                (500, left_to_ntex()),
                (101, left_to_ntex()),
                (103, left_to_ntex()),
                (204, left_to_ntex()),
                (205, left_to_ntex()),
                (304, left_to_ntex()),
            ])
        }
        when the_application_turned_chunks_off {
            let chunking = Chunking::TurnedOff;
            to turns_chunks_on_for_a_status_with_content_alone {
                equal(vec![
                    (200, left_to_ntex()),
                    (302, left_to_ntex()),
                    (500, left_to_ntex()),
                    (101, left_to_ntex_with_chunks_turned_off()),
                    (103, left_to_ntex_with_chunks_turned_off()),
                    (204, left_to_ntex_with_chunks_turned_off()),
                    (205, left_to_ntex_with_chunks_turned_off()),
                    (304, left_to_ntex_with_chunks_turned_off()),
                ])
            }
        }
        when the_request_is_http_2 {
            let version = Version::HTTP_2;
            to keeps_chunks_on {
                equal(vec![
                    (200, left_to_ntex()),
                    (302, left_to_ntex()),
                    (500, left_to_ntex()),
                    (101, left_to_ntex()),
                    (103, left_to_ntex()),
                    (204, left_to_ntex()),
                    (205, left_to_ntex()),
                    (304, left_to_ntex()),
                ])
            }
            when the_application_turned_chunks_off {
                let chunking = Chunking::TurnedOff;
                to turns_chunks_on_for_a_status_with_content_alone {
                    equal(vec![
                        (200, left_to_ntex()),
                        (302, left_to_ntex()),
                        (500, left_to_ntex()),
                        (101, left_to_ntex_with_chunks_turned_off()),
                        (103, left_to_ntex_with_chunks_turned_off()),
                        (204, left_to_ntex_with_chunks_turned_off()),
                        (205, left_to_ntex_with_chunks_turned_off()),
                        (304, left_to_ntex_with_chunks_turned_off()),
                    ])
                }
            }
        }
        when it_is_the_response_of_the_service_of_a_server_function {
            let producer = HandedOutBy::Service;

            to keeps_chunks_on {
                equal(vec![
                    (200, left_to_ntex()),
                    (302, left_to_ntex()),
                    (500, left_to_ntex()),
                    (101, left_to_ntex()),
                    (103, left_to_ntex()),
                    (204, left_to_ntex()),
                    (205, left_to_ntex()),
                    (304, left_to_ntex()),
                ])
            }
            when the_application_turned_chunks_off {
                let chunking = Chunking::TurnedOff;
                to turns_chunks_on_for_a_status_with_content_alone {
                    equal(vec![
                        (200, left_to_ntex()),
                        (302, left_to_ntex()),
                        (500, left_to_ntex()),
                        (101, left_to_ntex_with_chunks_turned_off()),
                        (103, left_to_ntex_with_chunks_turned_off()),
                        (204, left_to_ntex_with_chunks_turned_off()),
                        (205, left_to_ntex_with_chunks_turned_off()),
                        (304, left_to_ntex_with_chunks_turned_off()),
                    ])
                }
            }
            when the_request_is_http_2 {
                let version = Version::HTTP_2;
                to keeps_chunks_on {
                    equal(vec![
                        (200, left_to_ntex()),
                        (302, left_to_ntex()),
                        (500, left_to_ntex()),
                        (101, left_to_ntex()),
                        (103, left_to_ntex()),
                        (204, left_to_ntex()),
                        (205, left_to_ntex()),
                        (304, left_to_ntex()),
                    ])
                }
                when the_application_turned_chunks_off {
                    let chunking = Chunking::TurnedOff;
                    to turns_chunks_on_for_a_status_with_content_alone {
                        equal(vec![
                            (200, left_to_ntex()),
                            (302, left_to_ntex()),
                            (500, left_to_ntex()),
                            (101, left_to_ntex_with_chunks_turned_off()),
                            (103, left_to_ntex_with_chunks_turned_off()),
                            (204, left_to_ntex_with_chunks_turned_off()),
                            (205, left_to_ntex_with_chunks_turned_off()),
                            (304, left_to_ntex_with_chunks_turned_off()),
                        ])
                    }
                }
            }
        }
    }

    expect(body_handed_out(producer, method, body)) as the_body_of_a_response_handed_out {
        let producer = HandedOutBy::Service;
        let method = Method::GET;
        let body = SizeOfTheBody::Stream;

        to yields_its_chunks { equal((BodySize::Stream, "abc".to_owned())) }
        when the_body_has_a_length {
            let body = SizeOfTheBody::Sized;
            to yields_its_chunks { equal((BodySize::Sized(3), "abc".to_owned())) }
        }
        when the_body_is_empty {
            let body = SizeOfTheBody::Empty;
            to yields_no_chunk { equal((BodySize::Empty, String::new())) }
        }
        when there_is_no_body {
            let body = SizeOfTheBody::None;
            to yields_no_chunk { equal((BodySize::None, String::new())) }
        }
        when the_request_is_head {
            let method = Method::HEAD;
            to yields_its_chunks_also_for_head { equal((BodySize::Stream, "abc".to_owned())) }
        }
        when it_is_the_answer_of_a_handler {
            let producer = HandedOutBy::Handler;
            to yields_its_chunks { equal((BodySize::Stream, "abc".to_owned())) }
            when the_request_is_head {
                let method = Method::HEAD;
                to yields_its_chunks_also_for_head { equal((BodySize::Stream, "abc".to_owned())) }
            }
        }
    }
}

/// How a body of [`read_in_pieces`] ends after its chunks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BodyEnd {
    Ends,
    Fails,
}

/// A streamed body that yields its items as they are, an empty chunk
/// included, which `BodyStream` of ntex 4.13 leaves out.
struct AsGiven(VecDeque<Result<Bytes, Rc<dyn Error>>>);

impl MessageBody for AsGiven {
    fn size(&self) -> BodySize {
        BodySize::Stream
    }
    fn poll_next_chunk(
        &mut self,
        _: &mut Context<'_>,
    ) -> Poll<Option<Result<Bytes, Rc<dyn Error>>>> {
        Poll::Ready(self.0.pop_front())
    }
}

/// A body that [`contain`] handed out, read to its end.
#[derive(Debug, PartialEq, Eq)]
struct InPieces {
    /// The lengths of the chunks that it yielded.
    lengths: Vec<usize>,
    /// Those chunks, joined, are the bytes of the body of the response.
    same_bytes: bool,
    /// The connection was active each time a chunk was yielded.
    connected_until_the_end: bool,
    end: BodyEnd,
}

/// Reads, as [`contain`] hands it out for a request of `version` over a
/// connection with the write backpressure `threshold`, a body that yields a
/// chunk of each of `chunks`, a length, and then `end`.
async fn read_in_pieces(
    version: Version,
    threshold: usize,
    chunks: &'static [usize],
    end: BodyEnd,
) -> InPieces {
    let (_peer, transport) = IoTest::create();
    let shared =
        ntex::SharedCfg::new("pieces").add(IoConfig::new().set_write_backpressure(threshold));
    let io = Io::new(transport, shared);
    // 251 is prime, so no piece of a power of two looks like another.
    let whole: Vec<u8> = (0..=250u8).cycle().take(chunks.iter().sum()).collect();
    let mut rest = Bytes::from(whole.clone());
    let mut items: VecDeque<Result<Bytes, Rc<dyn Error>>> = chunks
        .iter()
        .map(|&length| Ok(rest.split_to(length)))
        .collect();
    if end == BodyEnd::Fails {
        items.push_back(Err(Rc::new(std::io::Error::other("the body fails"))));
    }
    let response = HttpResponse::Ok().body(Body::from_message(AsGiven(items)));
    let mut body = contain(version, Some(io.get_ref().clone()), response, Exit::Reply).take_body();
    let mut read = InPieces {
        lengths: Vec::new(),
        same_bytes: false,
        connected_until_the_end: true,
        end: BodyEnd::Ends,
    };
    let mut joined = Vec::new();
    while let Some(piece) = poll_fn(|cx| body.poll_next_chunk(cx)).await {
        let Ok(piece) = piece else {
            read.end = BodyEnd::Fails;
            break;
        };
        read.connected_until_the_end &= io.is_active();
        read.lengths.push(piece.len());
        joined.extend_from_slice(&piece);
    }
    read.same_bytes = joined == whole;
    read
}

/// A body whose bytes arrived in chunks of `lengths`, before its `end`.
fn arrived_in(lengths: &[usize], end: BodyEnd) -> InPieces {
    InPieces {
        lengths: lengths.to_vec(),
        same_bytes: true,
        connected_until_the_end: true,
        end,
    }
}

lets_expect! {
    expect(support::runtime::run(move || read_in_pieces(version, threshold, chunks, end))) as the_chunks_of_a_body_handed_out {
        let version = Version::HTTP_11;
        let threshold = 131_072;
        let chunks: &'static [usize] = &[131_072];
        let end = BodyEnd::Ends;

        to keep_their_length { equal(arrived_in(&[131_072], BodyEnd::Ends)) }
        when a_chunk_is_empty {
            let chunks: &'static [usize] = &[0, 3];
            to keep_their_length { equal(arrived_in(&[0, 3], BodyEnd::Ends)) }
        }
        when a_chunk_is_longer_than_the_write_backpressure_threshold {
            let chunks: &'static [usize] = &[131_073];
            to end_with_one_of_the_threshold { equal(arrived_in(&[1, 131_072], BodyEnd::Ends)) }
            when it_is_longer_by_64_kib {
                let chunks: &'static [usize] = &[196_608];
                to end_with_one_of_the_threshold { equal(arrived_in(&[65_536, 131_072], BodyEnd::Ends)) }
                when the_request_is_http_10 {
                    let version = Version::HTTP_10;
                    to end_with_one_of_the_threshold { equal(arrived_in(&[65_536, 131_072], BodyEnd::Ends)) }
                }
            }
            when it_is_longer_by_several_times_64_kib {
                let chunks: &'static [usize] = &[327_681];
                to are_split_at_each_64_kib_before_one_of_the_threshold { equal(arrived_in(&[65_536, 65_536, 65_536, 1, 131_072], BodyEnd::Ends)) }
            }
            when it_is_between_shorter_chunks {
                let chunks: &'static [usize] = &[3, 131_073, 5];
                to are_split_and_not_joined { equal(arrived_in(&[3, 1, 131_072, 5], BodyEnd::Ends)) }
            }
            when the_body_fails_after_it {
                let end = BodyEnd::Fails;
                to all_come_before_the_failure { equal(arrived_in(&[1, 131_072], BodyEnd::Fails)) }
            }
        }
        when the_threshold_is_256_kib {
            let threshold = 262_144;
            let chunks: &'static [usize] = &[196_608];
            to keep_their_length_up_to_it { equal(arrived_in(&[196_608], BodyEnd::Ends)) }
        }
        when the_threshold_is_shorter_than_64_kib {
            let threshold = 16_384;
            let chunks: &'static [usize] = &[65_537];
            to end_with_one_of_the_threshold { equal(arrived_in(&[49_153, 16_384], BodyEnd::Ends)) }
        }
        // The threshold is that of an HTTP/1 connection.
        when the_request_is_http_2 {
            let version = Version::HTTP_2;
            let chunks: &'static [usize] = &[65_536];
            to keep_their_length_up_to_64_kib { equal(arrived_in(&[65_536], BodyEnd::Ends)) }
            when a_chunk_is_longer_than_64_kib {
                let chunks: &'static [usize] = &[65_537];
                to are_split_at_64_kib { equal(arrived_in(&[65_536, 1], BodyEnd::Ends)) }
            }
            when a_chunk_has_several_times_64_kib {
                let chunks: &'static [usize] = &[196_609];
                to are_split_at_each_64_kib_to_the_end { equal(arrived_in(&[65_536, 65_536, 65_536, 1], BodyEnd::Ends)) }
            }
        }
    }
}

/// The length of a first chunk of a body of [`after_the_client_left`] below
/// the write backpressure threshold of its connection.
const SMALL: usize = 6;

/// The write backpressure threshold of the connections of
/// [`after_the_client_left`]. A [`MemoryPeer`] that settles takes as many
/// bytes, so what stays unsent after a first chunk of this length is too
/// little to hold the backpressure, and the body is polled for its second.
const WRITE_WATERMARK: usize = 64 * 1024;
const _: () = assert!(WRITE_WATERMARK <= wire::READ_ALLOWANCE);

/// The state of the connection, of the handler and of the response written
/// before the body of a response waits for its next chunk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Wait {
    /// The handler returned `Pending` once before its response, the first
    /// chunk is [`SMALL`], and `IoRef::notify_timeout` was not called on
    /// the connection.
    AwaitingHandler,
    /// The handler returned its response at its first poll.
    ImmediateHandler,
    /// The first chunk is as long as the write backpressure threshold of the
    /// connection, [`WRITE_WATERMARK`].
    LargeFirstChunk,
    /// `IoRef::notify_timeout`, which the timer of the connections of ntex-io
    /// calls, was called while the body waits.
    FiredTimer,
}

/// How the client leaves the connection while the body waits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Leaving {
    /// The peer is dropped.
    Closes,
    /// The peer ends its stream with `MemoryPeer::finish_writing` and stays.
    ClosesItsWritingSide,
    /// The peer fails the next read of the server with `MemoryPeer::reset`
    /// and stays.
    Resets,
}

/// What the client sent after the request whose body waits, which the
/// server has not decoded when the client leaves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Unread {
    Nothing,
    /// The byte `G`.
    AByte,
    /// The same request once more.
    ALaterRequest,
    /// Bytes `G`, as many as the read backpressure threshold of the
    /// connection, sent once the body waits.
    HoldingTheReadBackpressure,
}

/// Whether the HTTP/1 service keeps half-closed connections
/// (`HttpServiceConfig::set_half_close`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HalfClose {
    Off,
    On,
}

/// The circumstances of [`after_the_client_left`].
#[derive(Clone, Copy, Debug)]
struct Scene {
    wait: Wait,
    earlier: usize,
    version: wire::Version,
    leaving: Leaving,
    unread: Unread,
    half_close: HalfClose,
}

/// What happened, in the order in which [`after_the_client_left`] saw it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
    /// The client left the connection, as the [`Leaving`] of the scene says.
    Closed,
    /// The Owner of the response was cleaned up.
    Cleaned,
    /// The next chunk of the body was let out.
    Released,
}

/// The ends of one response of [`after_the_client_left`] that the handler
/// takes.
struct Gate {
    /// Lets out the second chunk of the body.
    release: oneshot::Receiver<()>,
    /// Told when the body waits for its second chunk.
    waits: oneshot::Sender<()>,
    /// Told when the Owner of the response is cleaned up.
    cleaned: oneshot::Sender<()>,
}

/// The ends of one response of [`after_the_client_left`] that the client
/// keeps.
struct Ends {
    release: oneshot::Sender<()>,
    waits: oneshot::Receiver<()>,
    cleaned: oneshot::Receiver<()>,
}

fn gate() -> (Gate, Ends) {
    let (release, released) = oneshot::channel();
    let (waits, waiting) = oneshot::channel();
    let (cleaned, cleanup) = oneshot::channel();
    (
        Gate {
            release: released,
            waits,
            cleaned,
        },
        Ends {
            release,
            waits: waiting,
            cleaned: cleanup,
        },
    )
}

/// The handler of [`after_the_client_left`]: it takes the next gate of
/// `gates`, and answers with the reply of a page, owned by a life whose
/// Owner tells the gate when it is cleaned up, which [`Reply::finish`]
/// finishes. The page yields its first chunk at once and its second when
/// the gate lets it out.
async fn waiting_body(
    req: HttpRequest,
    wait: Wait,
    gates: Rc<RefCell<VecDeque<Gate>>>,
    connection: Rc<RefCell<Option<IoRef>>>,
) -> HttpResponse {
    let Gate {
        release,
        waits,
        cleaned,
    } = gates
        .borrow_mut()
        .pop_front()
        .expect("a gate for each request");
    if wait != Wait::ImmediateHandler {
        let (sender, receiver) = oneshot::channel::<()>();
        ntex::rt::spawn(async move {
            let _ = sender.send(());
        });
        let _ = receiver.await;
    }
    *connection.borrow_mut() = req.io().cloned();
    let life = crate::owner::Life::root(crate::owner::Tasks::Run, None, None);
    life.enter(|| {
        on_cleanup(move || {
            let _ = cleaned.send(());
        });
    })
    .expect("the life runs");
    let first = match wait {
        Wait::LargeFirstChunk => req
            .io()
            .expect("the connection of an HTTP/1 request")
            .cfg()
            .write_backpressure(),
        _ => SMALL,
    };
    let body = futures::stream::once(async move { Ok(Bytes::from(vec![b'x'; first])) }).chain(
        futures::stream::once(async move {
            let _ = waits.send(());
            let _ = release.await;
            Ok::<_, std::io::Error>(Bytes::from_static(b"second"))
        }),
    );
    Reply::page(
        PageBody::of(body, PageSelection::of(&HeaderMap::new())),
        ResponseParts::default(),
    )
    .owned_by(life)
    .finish(&req)
}

/// Serves `earlier` responses whose bodies wait once and then end, and one
/// more whose body waits after the `wait` of `scene`, to requests of its
/// `version` on one connection over a [`MemoryPeer`], with half-closed
/// connections kept as its `half_close` says, and sends what its `unread`
/// says right after the last request, or, for
/// [`Unread::HoldingTheReadBackpressure`], once the last body waits. It
/// asserts that the read backpressure of the connection is on only for that
/// `unread`; then the client leaves as the `leaving` of `scene` says and the
/// runtime settles; then the next chunk of the body is let out and the
/// cleanup of the Owner of the last response is awaited, unless it came
/// before.
async fn after_the_client_left(scene: Scene) -> Vec<Event> {
    let Scene {
        wait,
        earlier,
        version,
        leaving,
        unread,
        half_close,
    } = scene;
    let gates = Rc::new(RefCell::new(VecDeque::new()));
    let connection = Rc::new(RefCell::new(None));
    let (served_gates, served_connection) = (gates.clone(), connection.clone());
    let shared = ntex::SharedCfg::new("waiting-body-stand")
        .add(ntex::io::IoConfig::new().set_write_backpressure(WRITE_WATERMARK))
        .add(ntex::http::HttpServiceConfig::new().set_half_close(half_close == HalfClose::On))
        .build();
    let mut peer = MemoryPeer::connector(
        shared,
        ntex::web::App::new().route(
            "/waits",
            ntex::web::get().to(move |req: HttpRequest| {
                waiting_body(req, wait, served_gates.clone(), served_connection.clone())
            }),
        ),
    )();
    let call = Call::get("/waits").header("host", "example.test");
    let request = wire::request(&call, version, Framing::ContentLength);
    for _ in 0..earlier {
        let (gate, ends) = gate();
        gates.borrow_mut().push_back(gate);
        peer.send(&request);
        peer.written_while_settling().await;
        support::runtime::within("the wait of an earlier body", ends.waits)
            .await
            .expect("the body waits");
        let _ = ends.release.send(());
        peer.response(&call).await;
    }
    let (last, mut ends) = gate();
    gates.borrow_mut().push_back(last);
    peer.send(&request);
    let _later = match unread {
        Unread::Nothing => None,
        Unread::AByte => {
            peer.send(b"G");
            None
        }
        Unread::ALaterRequest => {
            let (spare, ends) = gate();
            gates.borrow_mut().push_back(spare);
            peer.send(&request);
            Some(ends)
        }
        Unread::HoldingTheReadBackpressure => None,
    };
    peer.written_while_settling().await;
    support::runtime::within("the wait of the body", ends.waits)
        .await
        .expect("the body waits");
    if unread == Unread::HoldingTheReadBackpressure {
        let threshold = connection
            .borrow()
            .as_ref()
            .expect("the connection of an HTTP/1 request")
            .cfg()
            .read_backpressure();
        peer.send(&vec![b'G'; threshold]);
        peer.written_while_settling().await;
    }
    if wait == Wait::FiredTimer {
        connection
            .borrow()
            .as_ref()
            .expect("the connection of an HTTP/1 request")
            .notify_timeout();
        support::runtime::settle().await;
    }
    assert_eq!(
        connection
            .borrow()
            .as_ref()
            .expect("the connection of an HTTP/1 request")
            .is_rd_backpressure(),
        unread == Unread::HoldingTheReadBackpressure,
        "the read backpressure of the connection before the client leaves, with {unread:?} undecoded"
    );
    let mut events = vec![Event::Closed];
    let _peer = match leaving {
        Leaving::Closes => {
            drop(peer);
            None
        }
        Leaving::ClosesItsWritingSide => {
            peer.finish_writing().await;
            Some(peer)
        }
        Leaving::Resets => {
            peer.reset();
            Some(peer)
        }
    };
    support::runtime::settle().await;
    if matches!(ends.cleaned.try_recv(), Ok(Some(()))) {
        events.push(Event::Cleaned);
    }
    events.push(Event::Released);
    let _ = ends.release.send(());
    if !events.contains(&Event::Cleaned) {
        support::runtime::within("the cleanup after the release", ends.cleaned)
            .await
            .expect("the Owner is cleaned up");
        events.push(Event::Cleaned);
    }
    events
}

/// [`after_the_client_left`] when the client closes the connection with
/// nothing unread and the service keeps no half-closed connection.
async fn after_a_disconnect(wait: Wait, earlier: usize, version: wire::Version) -> Vec<Event> {
    after_the_client_left(Scene {
        wait,
        earlier,
        version,
        leaving: Leaving::Closes,
        unread: Unread::Nothing,
        half_close: HalfClose::Off,
    })
    .await
}

lets_expect! {
    expect(support::runtime::run(move || after_a_disconnect(wait, earlier, version))) as a_disconnect_while_the_body_of_a_response_waits {
        let wait = Wait::AwaitingHandler;
        let earlier = 0;
        let version = wire::Version::Http11;

        to cleans_up_before_the_next_chunk { equal(vec![Event::Closed, Event::Cleaned, Event::Released]) }
        when the_handler_answers_at_its_first_poll {
            let wait = Wait::ImmediateHandler;
            to cleans_up_before_the_next_chunk { equal(vec![Event::Closed, Event::Cleaned, Event::Released]) }
        }
        when the_first_chunk_exceeds_the_high_watermark {
            let wait = Wait::LargeFirstChunk;
            to cleans_up_before_the_next_chunk { equal(vec![Event::Closed, Event::Cleaned, Event::Released]) }
        }
        when a_timer_of_the_connection_fired {
            let wait = Wait::FiredTimer;
            to cleans_up_before_the_next_chunk { equal(vec![Event::Closed, Event::Cleaned, Event::Released]) }
        }
        when the_request_is_http_10 {
            let version = wire::Version::Http10;
            when the_handler_answers_at_its_first_poll {
                let wait = Wait::ImmediateHandler;
                to cleans_up_before_the_next_chunk { equal(vec![Event::Closed, Event::Cleaned, Event::Released]) }
            }
        }
        when earlier_bodies_waited_on_the_connection {
            let earlier = 2;
            to cleans_up_before_the_next_chunk { equal(vec![Event::Closed, Event::Cleaned, Event::Released]) }
            when the_handler_answers_at_its_first_poll {
                let wait = Wait::ImmediateHandler;
                to cleans_up_before_the_next_chunk { equal(vec![Event::Closed, Event::Cleaned, Event::Released]) }
            }
            when the_first_chunk_exceeds_the_high_watermark {
                let wait = Wait::LargeFirstChunk;
                to cleans_up_before_the_next_chunk { equal(vec![Event::Closed, Event::Cleaned, Event::Released]) }
            }
            when a_timer_of_the_connection_fired {
                let wait = Wait::FiredTimer;
                to cleans_up_before_the_next_chunk { equal(vec![Event::Closed, Event::Cleaned, Event::Released]) }
            }
        }
    }
}

/// The versions of the requests of [`every_body`].
const VERSIONS: [wire::Version; 2] = [wire::Version::Http10, wire::Version::Http11];

/// What precedes the wait of a body of [`every_body`].
const BEFORE: [Wait; 3] = [
    Wait::AwaitingHandler,
    Wait::ImmediateHandler,
    Wait::LargeFirstChunk,
];

/// Each version of [`VERSIONS`] with each wait of [`BEFORE`].
fn every_body() -> Vec<(wire::Version, Wait)> {
    VERSIONS
        .into_iter()
        .flat_map(|version| BEFORE.map(|wait| (version, wait)))
        .collect()
}

/// The pairs of [`every_body`] whose body [`after_the_client_left`], with
/// no earlier response and with `leaving`, `unread` and `half_close`, sees
/// kept until its next chunk: cleaned up after that chunk is let out. For
/// every other pair, the cleanup must come before.
async fn kept_until_the_next_chunk(
    leaving: Leaving,
    unread: Unread,
    half_close: HalfClose,
) -> Vec<(wire::Version, Wait)> {
    let mut kept = Vec::new();
    for (version, wait) in every_body() {
        let events = after_the_client_left(Scene {
            wait,
            earlier: 0,
            version,
            leaving,
            unread,
            half_close,
        })
        .await;
        if events == [Event::Closed, Event::Released, Event::Cleaned] {
            kept.push((version, wait));
        } else {
            assert_eq!(
                events,
                [Event::Closed, Event::Cleaned, Event::Released],
                "the events of {version:?} after {wait:?}"
            );
        }
    }
    kept
}

lets_expect! {
    expect(support::runtime::run(move || kept_until_the_next_chunk(leaving, unread, half_close))) as the_waiting_bodies_kept_until_their_next_chunk_after_the_client_left {
        let leaving = Leaving::Closes;
        let unread = Unread::Nothing;
        let half_close = HalfClose::Off;

        to are_none { equal(Vec::new()) }
        when a_byte_of_the_connection_is_undecoded {
            let unread = Unread::AByte;
            to are_all { equal(every_body()) }
        }
        when a_later_request_is_undecoded {
            let unread = Unread::ALaterRequest;
            to are_all { equal(every_body()) }
        }
        when the_undecoded_bytes_hold_the_read_backpressure {
            let unread = Unread::HoldingTheReadBackpressure;
            to are_all { equal(every_body()) }
        }
        when the_service_keeps_half_closed_connections {
            let half_close = HalfClose::On;
            to are_all { equal(every_body()) }
            when a_byte_of_the_connection_is_undecoded {
                let unread = Unread::AByte;
                to are_all { equal(every_body()) }
            }
            when a_later_request_is_undecoded {
                let unread = Unread::ALaterRequest;
                to are_all { equal(every_body()) }
            }
            when the_undecoded_bytes_hold_the_read_backpressure {
                let unread = Unread::HoldingTheReadBackpressure;
                to are_all { equal(every_body()) }
            }
        }
        when the_client_closes_its_writing_side_only {
            let leaving = Leaving::ClosesItsWritingSide;
            to are_none { equal(Vec::new()) }
            when a_byte_of_the_connection_is_undecoded {
                let unread = Unread::AByte;
                to are_all { equal(every_body()) }
            }
            when a_later_request_is_undecoded {
                let unread = Unread::ALaterRequest;
                to are_all { equal(every_body()) }
            }
            when the_undecoded_bytes_hold_the_read_backpressure {
                let unread = Unread::HoldingTheReadBackpressure;
                to are_all { equal(every_body()) }
            }
            when the_service_keeps_half_closed_connections {
                let half_close = HalfClose::On;
                to are_all { equal(every_body()) }
                when a_byte_of_the_connection_is_undecoded {
                    let unread = Unread::AByte;
                    to are_all { equal(every_body()) }
                }
                when a_later_request_is_undecoded {
                    let unread = Unread::ALaterRequest;
                    to are_all { equal(every_body()) }
                }
                when the_undecoded_bytes_hold_the_read_backpressure {
                    let unread = Unread::HoldingTheReadBackpressure;
                    to are_all { equal(every_body()) }
                }
            }
        }
        when the_next_read_of_the_connection_fails_with_a_reset {
            let leaving = Leaving::Resets;
            to are_none { equal(Vec::new()) }
            when a_byte_of_the_connection_is_undecoded {
                let unread = Unread::AByte;
                to are_none { equal(Vec::new()) }
            }
            when a_later_request_is_undecoded {
                let unread = Unread::ALaterRequest;
                to are_none { equal(Vec::new()) }
            }
            when the_undecoded_bytes_hold_the_read_backpressure {
                let unread = Unread::HoldingTheReadBackpressure;
                to are_all { equal(every_body()) }
            }
            when the_service_keeps_half_closed_connections {
                let half_close = HalfClose::On;
                to are_none { equal(Vec::new()) }
                when a_byte_of_the_connection_is_undecoded {
                    let unread = Unread::AByte;
                    to are_none { equal(Vec::new()) }
                }
                when a_later_request_is_undecoded {
                    let unread = Unread::ALaterRequest;
                    to are_none { equal(Vec::new()) }
                }
                when the_undecoded_bytes_hold_the_read_backpressure {
                    let unread = Unread::HoldingTheReadBackpressure;
                    to are_all { equal(every_body()) }
                }
            }
        }
    }
}
