use super::*;
use crate::entry::RefusalKind;
use crate::tests::support::{
    self,
    http::Call,
    wire::{self, Framing, MemoryPeer},
};
use futures::future::poll_fn;
use leptos::prelude::*;
use lets_expect::*;
use ntex::io::{Io, testing::IoTest};
use std::{
    cell::{Cell, RefCell},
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
    let mut response = contain(version, Some(io.get_ref().clone()), response, false);
    let mut body = response.take_body();
    let original_size = body.size() == BodySize::Stream;
    let result = poll_fn(|cx| body.poll_next_chunk(cx)).await;
    let original_result = match result {
        Some(Err(actual)) => fails && Rc::ptr_eq(&actual, &error),
        Some(Ok(bytes)) => !fails && bytes == b"body"[..],
        None => false,
    };
    Observation {
        terminated: io.is_closed(),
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
    expect(crate::tests::run_ntex(scope(version, fails))) as response_error_scope {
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
impl MessageBody for Producer {
    fn size(&self) -> BodySize {
        BodySize::Sized(4)
    }
    fn poll_next_chunk(
        &mut self,
        _: &mut Context<'_>,
    ) -> Poll<Option<Result<Bytes, Rc<dyn Error>>>> {
        self.polls.set(self.polls.get() + 1);
        Poll::Ready(Some(Err(Rc::new(std::io::Error::other(
            "body must not run for HEAD",
        )))))
    }
}
impl Drop for Producer {
    fn drop(&mut self) {
        *self.dropped.borrow_mut() = use_context::<Marker>().map(|v| v.0);
    }
}
#[derive(Debug, PartialEq)]
struct Lifetime {
    eof: bool,
    size: BodySize,
    polls: usize,
    retained_until_drop: bool,
    drop_context: Option<u8>,
    cleaned: usize,
    caller: Option<u8>,
}
/// Finishes, for HEAD, a reply owned by a life whose body is a [`Producer`]
/// that the life holds, polls the body when `poll` is set, and drops it.
async fn head_reply_of_a_life(poll: bool) -> Lifetime {
    let caller = Owner::new();
    caller.set();
    provide_context(Marker(7));
    let life = crate::owner::Life::root(
        crate::owner::OnPanic::Contain,
        crate::owner::Tasks::Run,
        None,
    );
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
    let response = HttpResponse::Ok().body(Body::from_message(Producer {
        polls: polls.clone(),
        dropped: dropped.clone(),
    }));
    let request = ntex::web::test::TestRequest::default()
        .method(Method::HEAD)
        .to_http_request();
    let mut response = Reply::assembled(response).owned_by(life).finish(&request);
    let mut body = response.take_body();
    let size = body.size();
    let eof = if poll {
        poll_fn(|cx| body.poll_next_chunk(cx)).await.is_none()
    } else {
        true
    };
    let retained_until_drop = dropped.borrow().is_none();
    drop(body);
    drop(response);
    let result = Lifetime {
        eof,
        size,
        polls: polls.get(),
        retained_until_drop,
        drop_context: *dropped.borrow(),
        cleaned: cleaned.load(Ordering::SeqCst),
        caller: use_context::<Marker>().map(|v| v.0),
    };
    caller.unset_with_forced_cleanup();
    result
}
fn preserves_lifetime(observed: &Lifetime) -> AssertionResult {
    equal(Lifetime {
        eof: true,
        size: BodySize::Sized(4),
        polls: 0,
        retained_until_drop: true,
        drop_context: Some(42),
        cleaned: 1,
        caller: Some(7),
    })(observed)
}
lets_expect! {
    expect(crate::tests::run_ntex(head_reply_of_a_life(poll))) as the_head_body_of_a_life {
        let poll = true;
        to skips_producer_poll_and_preserves_its_lifetime { preserves_lifetime }
        when dropped_without_poll {
            let poll = false;
            to preserves_the_unpolled_producer_lifetime { preserves_lifetime }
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
    let directory = crate::tests::temp_site_root("head_file_truncation");
    let path = directory.join("file.txt");
    std::fs::write(&path, "body").unwrap();
    let options = LeptosOptions::builder()
        .output_name("head_file")
        .site_root(directory.to_string_lossy().into_owned())
        .site_pkg_dir("")
        .build();
    let mut peer = MemoryPeer::serve(
        ntex::web::App::new()
            .state(options)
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

/// The pairs of a class of header fields and an authorship whose fields
/// join a response, as the section "Header fields" of the rustdoc of
/// `ResponseOptions` states them.
const JOINING: [(FieldClass, Authorship); 6] = [
    (FieldClass::Content, Authorship::Application),
    (FieldClass::Selection, Authorship::Application),
    (FieldClass::Freshness, Authorship::Application),
    (FieldClass::Application, Authorship::Application),
    (FieldClass::Freshness, Authorship::Refused),
    (FieldClass::Application, Authorship::Refused),
];

/// The pairs of a class of header fields and an authorship for which
/// [`applies`] holds and the pair is not in [`JOINING`], or the other way
/// round.
fn applied_unlike_joining() -> Vec<(FieldClass, Authorship)> {
    FieldClass::ALL
        .iter()
        .flat_map(|&class| {
            Authorship::ALL
                .iter()
                .map(move |&authorship| (class, authorship))
        })
        .filter(|&(class, authorship)| {
            applies(class, authorship) != JOINING.contains(&(class, authorship))
        })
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
    let mut response = HttpResponse::BadRequest().finish();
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
    expect(applied_unlike_joining()) as the_fields_of_each_class_for_each_authorship {
        to join_a_response_as_the_rustdoc_of_response_options_states {
            equal(Vec::<(FieldClass, Authorship)>::new())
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
        when the_adapter_refused {
            let authorship = Authorship::Refused;
            to keep_the_status_and_join_the_freshness_and_application_fields {
                equal(Applied {
                    status: 400,
                    fields: vec!["cache-control", "x-application"],
                })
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
    let mut fields = response
        .headers()
        .iter()
        .map(|(name, value)| {
            (
                name.as_str().to_owned(),
                value.to_str().unwrap_or_default().to_owned(),
            )
        })
        .collect::<Vec<_>>();
    fields.sort();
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

/// An [`Answer`] with `status`, no reason phrase, no header fields and no
/// body.
fn bare(status: u16) -> Answer {
    Answer {
        status,
        reason: None,
        fields: Vec::new(),
        body: String::new(),
    }
}

lets_expect! {
    expect(samples_of_another_kind()) as the_samples_of_the_refusals {
        to are_each_of_their_own_kind { equal(Vec::<RefusalKind>::new()) }
    }

    expect(crate::tests::run_ntex(answer_of(kind))) as the_response_of_a_refusal {
        when the_options_are_missing {
            let kind = RefusalKind::MissingOptions;
            to is_an_empty_500 { equal(bare(500)) }
        }
        when the_request_scope_is_missing {
            let kind = RefusalKind::MissingScope;
            to is_an_empty_500 { equal(bare(500)) }
        }
        when the_application_panicked_without_a_panic_response {
            let kind = RefusalKind::ApplicationPanic;
            to is_an_empty_500 { equal(bare(500)) }
        }
        when the_rendering_mode_is_unsupported {
            let kind = RefusalKind::UnsupportedSsrMode;
            to is_a_500_that_says_so {
                equal(Answer {
                    body: "This rendering mode is not supported.".to_owned(),
                    ..bare(500)
                })
            }
        }
        when nothing_is_at_the_path {
            let kind = RefusalKind::NotFound;
            to is_an_empty_404 { equal(bare(404)) }
        }
        when each_stored_coding_is_refused {
            let kind = RefusalKind::NotAcceptable;
            to is_a_406_that_varies_by_accept_encoding {
                equal(Answer {
                    fields: vec![("vary".to_owned(), "Accept-Encoding".to_owned())],
                    ..bare(406)
                })
            }
        }
        when no_server_function_is_at_the_path {
            let kind = RefusalKind::UnknownServerFn;
            to is_a_400_that_names_the_path_and_the_likely_causes {
                equal(Answer {
                    body: "Could not find a server function at the route /api/f. \n\nIt's likely that either\n1. The API prefix you specify in the `#[server]` macro doesn't match the prefix at which your server function handler is mounted, or\n2. You are on a platform that doesn't support automatic server function registration and you need to call register_explicit() on the server function type, somewhere in your `main` function.".to_owned(),
                    ..bare(400)
                })
            }
        }
        when the_server_functions_at_the_path_take_other_methods {
            let kind = RefusalKind::MethodNotAllowed;
            to is_a_405_that_allows_their_methods {
                equal(Answer {
                    fields: vec![("allow".to_owned(), "GET, POST".to_owned())],
                    body: "Server function at route /api/f does not accept method PUT.".to_owned(),
                    ..bare(405)
                })
            }
        }
        when the_payload_exceeds_the_limit {
            let kind = RefusalKind::PayloadTooLarge;
            to is_a_413_that_states_the_limit {
                equal(Answer {
                    fields: vec![("content-type".to_owned(), "text/plain; charset=utf-8".to_owned())],
                    body: "payload exceeds limit of 64 bytes".to_owned(),
                    ..bare(413)
                })
            }
        }
        when the_handshake_misses_a_requirement {
            let kind = RefusalKind::Handshake;
            to is_the_refusal_of_that_requirement {
                equal(Answer {
                    reason: Some("Unsupported version"),
                    fields: vec![("sec-websocket-version".to_owned(), "13, 8, 7".to_owned())],
                    ..bare(400)
                })
            }
        }
        when a_limit_of_static_generation_refused {
            let kind = RefusalKind::Capacity;
            to is_an_empty_503 { equal(bare(503)) }
        }
        when static_generation_failed {
            let kind = RefusalKind::StaticUnavailable;
            to is_an_empty_500 { equal(bare(500)) }
        }
    }
}

/// The status, the number of header fields and the body size of the
/// response that [`Reply::finish`] gives for [`Reply::detached`].
fn detached_response() -> (u16, usize, BodySize) {
    let request = ntex::web::test::TestRequest::default().to_http_request();
    let response = Reply::detached().finish(&request);
    (
        response.status().as_u16(),
        response.headers().len(),
        response.body().size(),
    )
}

lets_expect! {
    expect(detached_response()) as the_response_of_a_detached_reply {
        to is_a_200_without_fields_or_body { equal((200, 0, BodySize::Empty)) }
    }
}
