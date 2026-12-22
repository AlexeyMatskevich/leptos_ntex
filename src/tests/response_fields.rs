//! What a client receives of the header fields that a page or a server
//! function sets through `ResponseOptions`, read on the wire of the HTTP/1
//! service of ntex over `support::wire::MemoryPeer`.

use super::*;
use leptos_router::Method;
use lets_expect::*;
use ntex::http::header::{self, HeaderName, HeaderValue};
use ntex::web::App;
use std::panic::{self, AssertUnwindSafe};
use support::{
    http::Call,
    wire::{self, Framing, MemoryPeer, Version},
};

/// The output of `run`, or `Err` of the message of a run that failed.
fn caught<T>(run: impl FnOnce() -> T) -> Result<T, String> {
    panic::catch_unwind(AssertUnwindSafe(run)).map_err(|payload| {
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

/// The values of the lines named `name` in the head of the response to a
/// GET of a page rendered by `render_app_to_stream`, whose component
/// appends each of `values` to `name` through `ResponseOptions`, that are
/// among `values`, in the order of the head; `Err` of the message of a run
/// that failed.
fn sent(name: &'static str, values: &'static [&'static str]) -> Result<Vec<String>, String> {
    caught(|| {
        support::runtime::run(move || async move {
            let page = move || {
                let options = use_context::<crate::ResponseOptions>()
                    .expect("a rendered page has ResponseOptions");
                for value in values {
                    options.append_header(
                        HeaderName::from_static(name),
                        HeaderValue::from_static(value),
                    );
                }
                view! { <p>"Page"</p> }
            };
            let options = LeptosOptions::builder()
                .output_name("response_fields")
                .build();
            let mut peer = MemoryPeer::serve(
                App::new()
                    .with_config(ntex::web::WebAppConfig::new().set_value(options))
                    .route("/", crate::render_app_to_stream(page, Method::Get)),
            )
            .await;
            let call = Call::get("/").header("host", "example.test");
            peer.send(&wire::request(
                &call,
                Version::Http11,
                Framing::ContentLength,
            ));
            let head = peer.response(&call).await.head;
            head.values(name)
                .into_iter()
                .map(|value| String::from_utf8_lossy(value).into_owned())
                .filter(|value| values.contains(&value.as_str()))
                .collect()
        })
    })
}

#[server(name = CloseConnection, prefix = "/api", endpoint = "close_connection", server = crate::NtexServerFnBackend)]
async fn close_connection(close: bool) -> Result<(), ServerFnError> {
    if close {
        expect_context::<crate::ResponseOptions>()
            .insert_header(header::CONNECTION, HeaderValue::from_static("close"));
    }
    Ok(())
}

/// What answers the calls of [`two_calls_on_one_connection`].
#[derive(Clone, Copy)]
enum Answerer {
    /// A page rendered by `render_app_to_stream`.
    Page,
    /// The server function `close_connection`, served by `handle_server_fns`.
    ServerFunction,
}

/// The statuses of the responses to two calls to `answerer`, the second sent
/// after the response to the first, over one HTTP/1.1 connection;
/// `answerer` sets `Connection: close` through `ResponseOptions` when
/// `close` holds. `Err` of the message of a run that failed, such as the
/// one of a connection that the server ended before the second response.
fn two_calls_on_one_connection(answerer: Answerer, close: bool) -> Result<Vec<u16>, String> {
    caught(|| {
        support::runtime::run(move || async move {
            let page = move || {
                if close {
                    use_context::<crate::ResponseOptions>()
                        .expect("a rendered page has ResponseOptions")
                        .insert_header(header::CONNECTION, HeaderValue::from_static("close"));
                }
                view! { <p>"Page"</p> }
            };
            let options = LeptosOptions::builder()
                .output_name("response_fields")
                .build();
            let mut peer = MemoryPeer::serve(
                App::new()
                    .with_config(ntex::web::WebAppConfig::new().set_value(options))
                    .route("/", crate::render_app_to_stream(page, Method::Get))
                    .route("/api/{tail}*", crate::handle_server_fns()),
            )
            .await;
            let call = match answerer {
                Answerer::Page => Call::get("/"),
                Answerer::ServerFunction => Call::post("/api/close_connection")
                    .header("content-type", "application/x-www-form-urlencoded")
                    .body([if close { "close=true" } else { "close=false" }]),
            }
            .header("host", "example.test");
            let mut statuses = Vec::new();
            for _ in 0..2 {
                peer.send(&wire::request(
                    &call,
                    Version::Http11,
                    Framing::ContentLength,
                ));
                statuses.push(peer.response(&call).await.head.status);
            }
            statuses
        })
    })
}

lets_expect! {
    expect(two_calls_on_one_connection(answerer, close)) as two_calls_on_one_http_1_1_connection {
        let answerer = Answerer::Page;
        let close = false;
        to are_both_answered { equal(Ok(vec![200, 200])) }
        when the_page_sets_connection_close {
            let close = true;
            to are_both_answered { equal(Ok(vec![200, 200])) }
        }
        when they_go_to_a_server_function {
            let answerer = Answerer::ServerFunction;
            to are_both_answered { equal(Ok(vec![200, 200])) }
            when it_sets_connection_close {
                let close = true;
                to are_both_answered { equal(Ok(vec![200, 200])) }
            }
        }
    }
}

lets_expect! {
    expect(sent(name, values)) as a_field_that_a_page_sets_through_response_options {
        let name = "x-application";
        let values: &'static [&'static str] = &["one", "two"];
        to is_sent_with_each_value { equal(Ok(vec!["one".to_owned(), "two".to_owned()])) }
        when the_field_is_a_content_digest {
            let name = "content-digest";
            let values: &'static [&'static str] = &["sha-256=:aGVsbG8=:", "sha-512=:d29ybGQ=:"];
            to is_sent_with_each_value { equal(Ok(vec!["sha-256=:aGVsbG8=:".to_owned(), "sha-512=:d29ybGQ=:".to_owned()])) }
        }
        when the_field_belongs_to_the_transport {
            when it_is_connection {
                let name = "connection";
                let values: &'static [&'static str] = &["x-option"];
                to is_not_sent { equal(Ok(Vec::<String>::new())) }
            }
            when it_is_keep_alive {
                let name = "keep-alive";
                let values: &'static [&'static str] = &["timeout=1"];
                to is_not_sent { equal(Ok(Vec::<String>::new())) }
            }
            when it_is_proxy_connection {
                let name = "proxy-connection";
                let values: &'static [&'static str] = &["keep-alive"];
                to is_not_sent { equal(Ok(Vec::<String>::new())) }
            }
            when it_is_te {
                let name = "te";
                let values: &'static [&'static str] = &["trailers"];
                to is_not_sent { equal(Ok(Vec::<String>::new())) }
            }
            when it_is_trailer {
                let name = "trailer";
                let values: &'static [&'static str] = &["x-t"];
                to is_not_sent { equal(Ok(Vec::<String>::new())) }
            }
            when it_is_transfer_encoding {
                let name = "transfer-encoding";
                let values: &'static [&'static str] = &["gzip"];
                to is_not_sent { equal(Ok(Vec::<String>::new())) }
            }
            when it_is_upgrade {
                let name = "upgrade";
                let values: &'static [&'static str] = &["foo"];
                to is_not_sent { equal(Ok(Vec::<String>::new())) }
            }
            when it_is_content_length {
                let name = "content-length";
                let values: &'static [&'static str] = &["5"];
                to is_not_sent { equal(Ok(Vec::<String>::new())) }
            }
            when it_is_a_websocket_field {
                let name = "sec-websocket-x";
                let values: &'static [&'static str] = &["1"];
                to is_not_sent { equal(Ok(Vec::<String>::new())) }
            }
        }
    }
}
