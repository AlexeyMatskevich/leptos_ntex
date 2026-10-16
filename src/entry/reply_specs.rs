use super::*;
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
