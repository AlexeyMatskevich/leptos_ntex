//! What [`settle_form_redirect`] leaves of a response on which
//! `Res::redirect` of `NtexServerResponse` was called: by the status of the
//! response before the first call, the number of calls, and whether the
//! target of the last call has the origin of the request; and, for one call,
//! by the `Host` field lines of the request, the forwarding field that it
//! carries, the authority of its URI and its version, and by the form of the
//! target against the origin of a request and the query of that target under
//! the default `WebAppConfig`;
//! `src/tests/form_redirect_origin.rs` gives that origin over HTTP/1.1 under
//! other configurations. And the mark that it
//! puts on a response, by the number of calls of `Res::redirect` on it and
//! whether the target of the last call has the origin of the request; and
//! what it leaves of a response on which `Res::redirect` was not called.

use super::*;
use lets_expect::{AssertionError, AssertionResult, lets_expect};
use ntex::http::Version;
use server_fn::response::Res;

/// A target with the origin of the request of [`settled`].
const OWN: &str = "/next";

/// A target with another origin than the request of [`settled`].
const FOREIGN: &str = "http://other.test/next";

/// The status and the `Location` of a response with the status `status`
/// once `Res::redirect` was called on it with each of `targets`, in this
/// order, and [`settle_form_redirect`] settled it for a request to
/// `http://example.test`.
fn settled(status: u16, targets: &[&str]) -> (u16, Option<String>) {
    let request = ntex::web::test::TestRequest::with_uri("/api/f")
        .header("host", "example.test")
        .to_http_request();
    settled_for(&request, status, targets)
}

/// The status and the `Location` of a response with the status `status`
/// once `Res::redirect` was called on it with each of `targets`, in this
/// order, and [`settle_form_redirect`] settled it for `request`.
fn settled_for(request: &HttpRequest, status: u16, targets: &[&str]) -> (u16, Option<String>) {
    let _scope = crate::RequestScope::new();
    let mut response = NtexServerResponse::from(
        HttpResponse::builder(ntex::http::StatusCode::from_u16(status).unwrap()).build(),
    );
    for target in targets {
        response.redirect(target);
    }
    let mut response = response.take();
    settle_form_redirect(&mut response, request);
    let location = response
        .headers()
        .get(header::LOCATION)
        .map(|value| value.to_str().unwrap().to_owned());
    (response.status().as_u16(), location)
}

/// Each status of a table, with what [`settled`] leaves for it.
type FromEachStatus = Vec<(u16, (u16, Option<String>))>;

/// Each status from 100 to 999, with what [`settled`] leaves of a response
/// with that status and `targets`.
fn settled_from_each_status(targets: &[&str]) -> FromEachStatus {
    (100..=999)
        .map(|status| (status, settled(status, targets)))
        .collect()
}

/// The outcome of each status of `settled` is `expected` of that status; the
/// failure names each status whose outcome is not.
fn each_have(
    expected: impl Fn(u16) -> (u16, Option<&'static str>),
) -> impl Fn(&FromEachStatus) -> AssertionResult {
    move |settled| {
        let others = settled
            .iter()
            .filter(|(status, outcome)| {
                let (expected_status, expected_location) = expected(*status);
                *outcome != (expected_status, expected_location.map(str::to_owned))
            })
            .map(|(status, outcome)| format!("{status}: {outcome:?}"))
            .collect::<Vec<_>>();
        if others.is_empty() {
            Ok(())
        } else {
            Err(AssertionError::new(others))
        }
    }
}

/// A status before the redirect, given back without a `Location`.
fn given_back(status: u16) -> (u16, Option<&'static str>) {
    (status, None)
}

/// The redirect to [`OWN`], whatever the status before it.
fn redirected_to_own(_: u16) -> (u16, Option<&'static str>) {
    (302, Some(OWN))
}

lets_expect! {
    expect(settled_from_each_status(targets)) as a_redirect_settled_by_the_service_of_a_server_function {
        let targets: &[&str] = &[FOREIGN];

        to gives_back_the_status_before_the_redirect_without_a_location { each_have(given_back) }
        when the_target_has_the_origin_of_the_request {
            let targets: &[&str] = &[OWN];
            to keeps_the_redirect { each_have(redirected_to_own) }
        }
        when it_was_redirected_twice {
            let targets: &[&str] = &[OWN, FOREIGN];
            to gives_back_the_status_before_the_first_redirect_without_a_location { each_have(given_back) }
            when the_last_target_has_the_origin_of_the_request {
                let targets: &[&str] = &[FOREIGN, OWN];
                to keeps_the_last_redirect { each_have(redirected_to_own) }
            }
        }
    }
}

/// The `Location` of another origin of a response on which `Res::redirect`
/// was not called.
const ELSEWHERE: &str = "http://other.test/items/1";

/// Each status from 100 to 999, with the status and the `Location` of a
/// response with that status and the `Location` [`ELSEWHERE`], on which
/// `Res::redirect` was not called, once [`settle_form_redirect`] settled it
/// for a request to `http://example.test`.
fn left_without_a_redirect_from_each_status() -> FromEachStatus {
    let request = ntex::web::test::TestRequest::with_uri("/api/f")
        .header("host", "example.test")
        .to_http_request();
    (100..=999)
        .map(|status| {
            let mut response =
                HttpResponse::builder(ntex::http::StatusCode::from_u16(status).unwrap())
                    .header(header::LOCATION, ELSEWHERE)
                    .build();
            settle_form_redirect(&mut response, &request);
            let location = response
                .headers()
                .get(header::LOCATION)
                .map(|value| value.to_str().unwrap().to_owned());
            (status, (response.status().as_u16(), location))
        })
        .collect()
}

/// A response left with its status and its `Location` [`ELSEWHERE`].
fn left_as_it_was(status: u16) -> (u16, Option<&'static str>) {
    (status, Some(ELSEWHERE))
}

lets_expect! {
    expect(left_without_a_redirect_from_each_status()) as a_response_that_was_not_redirected {
        to keeps_its_status_and_its_location { each_have(left_as_it_was) }
    }
}

/// The head of a request: its URI, its version, a `Host` field line for each
/// of `hosts`, in this order, and the field `forwarding`, if any.
#[derive(Clone, Copy, Debug)]
struct Head {
    uri: &'static str,
    version: Version,
    hosts: &'static [&'static str],
    forwarding: Option<(&'static str, &'static str)>,
}

fn request_of(head: Head) -> HttpRequest {
    let mut request = ntex::web::test::TestRequest::with_uri(head.uri).version(head.version);
    for host in head.hosts {
        request = request.header("host", *host);
    }
    if let Some((name, value)) = head.forwarding {
        request = request.header(name, value);
    }
    request.to_http_request()
}

/// What [`settle_form_redirect`] leaves of a `500` response once
/// `Res::redirect` was called on it with `target`, for a request with `head`.
fn settled_against(head: Head, target: &str) -> (u16, Option<String>) {
    settled_for(&request_of(head), 500, &[target])
}

lets_expect! {
    expect(settled_against(Head { uri, version: Version::HTTP_11, hosts, forwarding: None }, target)) as a_redirect_settled_against_the_host_of_the_request {
        let uri = "/api/f";
        let hosts: &'static [&'static str] = &["example.test"];
        let target = "http://example.test/next";

        to keeps_a_target_with_the_host_of_its_host_line { equal((302, Some(OWN.to_owned()))) }
        when the_request_has_no_host_line {
            let hosts: &'static [&'static str] = &[];
            let target = "http://localhost:8080/next";
            to keeps_a_target_with_the_host_of_the_configuration { equal((302, Some(OWN.to_owned()))) }
            when the_uri_of_the_request_has_an_authority {
                let uri = "http://example.test/api/f";
                let target = "http://example.test/next";
                to keeps_a_target_with_that_authority { equal((302, Some(OWN.to_owned()))) }
            }
        }
        when the_request_has_two_host_lines {
            let hosts: &'static [&'static str] = &["example.test", "other.test"];
            to gives_back_the_status_before_the_redirect_without_a_location { equal((500, None)) }
            when the_target_is_a_path {
                let target = OWN;
                to keeps_the_redirect { equal((302, Some(OWN.to_owned()))) }
            }
        }
    }
}

/// The `Host` field lines of a request that has more than one.
const HOST_LINES: [&[&str]; 4] = [
    &["example.test", "other.test"],
    &["other.test", "example.test"],
    &["example.test", "example.test"],
    &["example.test", "example.test", "other.test"],
];

/// No forwarding field, `X-Forwarded-Host` and `Forwarded` with a `host`, and
/// `Forwarded` with only a `for`.
const FORWARDING: [Option<(&str, &str)>; 4] = [
    None,
    Some(("x-forwarded-host", "other.test")),
    Some(("forwarded", "host=other.test")),
    Some(("forwarded", "for=192.0.2.1")),
];

const URIS: [&str; 2] = ["/api/f", "http://example.test/api/f"];

const VERSIONS: [Version; 2] = [Version::HTTP_11, Version::HTTP_2];

/// Absolute targets with each host that [`HOST_LINES`], [`FORWARDING`] and
/// [`URIS`] name, and with `localhost:8080`.
const ABSOLUTE_TARGETS: [&str; 3] = [
    "http://example.test/next",
    "http://other.test/next",
    "http://localhost:8080/next",
];

/// Each request of a table, with what [`settled_against`] leaves for it.
type Settled = Vec<(String, (u16, Option<String>))>;

/// Each request of the product of [`HOST_LINES`], [`FORWARDING`], [`URIS`]
/// and [`VERSIONS`], with what [`settled_against`] leaves for it and each of
/// `targets`.
fn with_more_host_lines(targets: &[&str]) -> Settled {
    let mut settled = Vec::new();
    for hosts in HOST_LINES {
        for forwarding in FORWARDING {
            for uri in URIS {
                for version in VERSIONS {
                    for target in targets {
                        let head = Head {
                            uri,
                            version,
                            hosts,
                            forwarding,
                        };
                        let cell = format!("{head:?} -> {target}");
                        settled.push((cell, settled_against(head, target)));
                    }
                }
            }
        }
    }
    settled
}

/// Each outcome of `settled` is `expected`; the failure names each request
/// whose outcome is not.
fn each_be(expected: (u16, Option<&'static str>)) -> impl Fn(&Settled) -> AssertionResult {
    move |settled| {
        let expected = (expected.0, expected.1.map(str::to_owned));
        let others = settled
            .iter()
            .filter(|(_, outcome)| *outcome != expected)
            .map(|(cell, outcome)| format!("{cell}: {outcome:?}"))
            .collect::<Vec<_>>();
        if others.is_empty() {
            Ok(())
        } else {
            Err(AssertionError::new(others))
        }
    }
}

lets_expect! {
    expect(with_more_host_lines(targets)) as a_redirect_settled_for_a_request_with_more_than_one_host_line {
        let targets: &[&str] = &ABSOLUTE_TARGETS;
        to gives_back_the_status_before_the_redirect_without_a_location_for_an_absolute_target { each_be((500, None)) }
        when the_target_is_a_path {
            let targets: &[&str] = &[OWN];
            to keeps_the_redirect { each_be((302, Some(OWN))) }
        }
    }
}

/// Requests with one `Host` field line or none, each with its origin under
/// the default `WebAppConfig`: the authority of an absolute URI comes before
/// the `Host` value, a `Host` value that is not a `host[:port]` is skipped,
/// and the host of the configuration is `localhost:8080`.
const ORIGINS: [(Head, &str); 10] = {
    const fn head(uri: &'static str, hosts: &'static [&'static str]) -> Head {
        Head {
            uri,
            version: Version::HTTP_11,
            hosts,
            forwarding: None,
        }
    }
    const HOST: &[&str] = &["example.test"];
    const NO_HOST: &[&str] = &[];
    const NOT_A_HOST: &[&str] = &["user@example.test"];
    const WITH_A_PORT: &[&str] = &["example.test:8080"];
    const OF_THE_HOST: &str = "http://example.test/api/f";
    const OF_ANOTHER_HOST: &str = "http://uri.test/api/f";
    [
        (head("/api/f", HOST), "http://example.test"),
        (head("/api/f", NO_HOST), "http://localhost:8080"),
        (head("/api/f", NOT_A_HOST), "http://localhost:8080"),
        (head("/api/f", WITH_A_PORT), "http://example.test:8080"),
        (head(OF_THE_HOST, HOST), "http://example.test"),
        (head(OF_THE_HOST, NO_HOST), "http://example.test"),
        (head(OF_THE_HOST, NOT_A_HOST), "http://example.test"),
        (head(OF_ANOTHER_HOST, HOST), "http://uri.test"),
        (head(OF_ANOTHER_HOST, NO_HOST), "http://uri.test"),
        (head(OF_ANOTHER_HOST, NOT_A_HOST), "http://uri.test"),
    ]
};

/// A form of the target of `Res::redirect` for a request of the origin
/// `scheme://authority`.
#[derive(Clone, Copy, Debug)]
enum Form {
    /// `scheme://authority/next`.
    OfTheOrigin,
    /// `SCHEME://authority/next`.
    SchemeInUpperCase,
    /// `scheme://user@authority/next`.
    WithUserinfo,
    /// [`OWN`].
    Path,
    /// [`FOREIGN`].
    OfAnotherOrigin,
    /// `http://[::1/next`, which is not a URI.
    NotAUri,
}

impl Form {
    fn of(self, origin: &str) -> String {
        let (scheme, authority) = origin.split_once("://").unwrap();
        match self {
            Self::OfTheOrigin => format!("{origin}/next"),
            Self::SchemeInUpperCase => format!("{}://{authority}/next", scheme.to_uppercase()),
            Self::WithUserinfo => format!("{scheme}://user@{authority}/next"),
            Self::Path => OWN.to_owned(),
            Self::OfAnotherOrigin => FOREIGN.to_owned(),
            Self::NotAUri => "http://[::1/next".to_owned(),
        }
    }
}

/// Each request of [`ORIGINS`], with what [`settled_against`] leaves for it
/// and the target of `form` for its origin.
fn by_form(form: Form) -> Settled {
    ORIGINS
        .iter()
        .map(|(head, origin)| {
            let target = form.of(origin);
            let cell = format!("{head:?} -> {target}");
            (cell, settled_against(*head, &target))
        })
        .collect()
}

lets_expect! {
    expect(by_form(form)) as a_redirect_settled_against_the_origin_of_the_request {
        let form = Form::OfTheOrigin;
        to keeps_the_redirect { each_be((302, Some(OWN))) }
        when the_scheme_of_the_target_is_in_upper_case {
            let form = Form::SchemeInUpperCase;
            to keeps_the_redirect { each_be((302, Some(OWN))) }
        }
        when the_target_is_a_path {
            let form = Form::Path;
            to keeps_the_redirect { each_be((302, Some(OWN))) }
        }
        when the_target_has_userinfo {
            let form = Form::WithUserinfo;
            to gives_back_the_status_before_the_redirect_without_a_location { each_be((500, None)) }
        }
        when the_target_has_another_origin {
            let form = Form::OfAnotherOrigin;
            to gives_back_the_status_before_the_redirect_without_a_location { each_be((500, None)) }
        }
        when the_target_is_not_a_uri {
            let form = Form::NotAUri;
            to gives_back_the_status_before_the_redirect_without_a_location { each_be((500, None)) }
        }
    }
}

/// Each query of a target `/next`, as the tail after `/next`, with the
/// reference that the redirect keeps: the target without a final `?` that
/// is its only `?`.
const QUERIES: [(&str, &str); 7] = [
    ("", "/next"),
    ("?", "/next"),
    ("?step=2", "/next?step=2"),
    ("??", "/next??"),
    ("?step=2?", "/next?step=2?"),
    ("?a?b", "/next?a?b"),
    ("?step=2??", "/next?step=2??"),
];

/// Each request and target of a table, with what [`settled_against`] leaves
/// for it and the reference that its redirect keeps.
type Kept = Vec<(String, (u16, Option<String>), &'static str)>;

/// Each request of [`ORIGINS`] and each query of [`QUERIES`], with what
/// [`settled_against`] leaves for it and the target of `form` for its origin
/// followed by that query, and the reference of that query.
fn by_query(form: Form) -> Kept {
    let mut settled = Vec::new();
    for (head, origin) in ORIGINS {
        for (query, kept) in QUERIES {
            let target = format!("{}{query}", form.of(origin));
            let cell = format!("{head:?} -> {target}");
            settled.push((cell, settled_against(head, &target), kept));
        }
    }
    settled
}

/// Each outcome of `settled` is the redirect to the reference of its query;
/// the failure names each request and target whose outcome is not.
fn each_keep_its_reference() -> impl Fn(&Kept) -> AssertionResult {
    |settled| {
        let others = settled
            .iter()
            .filter(|(_, outcome, kept)| *outcome != (302, Some((*kept).to_owned())))
            .map(|(cell, outcome, _)| format!("{cell}: {outcome:?}"))
            .collect::<Vec<_>>();
        if others.is_empty() {
            Ok(())
        } else {
            Err(AssertionError::new(others))
        }
    }
}

lets_expect! {
    expect(by_query(form)) as the_query_of_a_redirect_settled_against_the_origin_of_the_request {
        let form = Form::OfTheOrigin;
        to keeps_the_reference_without_a_final_question_mark_that_is_its_only_one { each_keep_its_reference() }
        when the_target_is_a_path {
            let form = Form::Path;
            to keeps_the_reference_without_a_final_question_mark_that_is_its_only_one { each_keep_its_reference() }
        }
    }
}

/// The [`FormRedirectRead`] that [`settle_form_redirect`] leaves on a `500`
/// response once `Res::redirect` was called on it with each of `targets`,
/// in this order, for a request to `http://example.test`.
fn read_by_the_settlement(targets: &[&str]) -> Option<FormRedirectRead> {
    let request = ntex::web::test::TestRequest::with_uri("/api/f")
        .header("host", "example.test")
        .to_http_request();
    let _scope = crate::RequestScope::new();
    let mut response = NtexServerResponse::from(HttpResponse::InternalServerError().build());
    for target in targets {
        response.redirect(target);
    }
    let mut response = response.take();
    settle_form_redirect(&mut response, &request);
    response.extensions().get::<FormRedirectRead>().copied()
}

lets_expect! {
    expect(read_by_the_settlement(targets)) as the_mark_of_a_settled_response {
        let targets: &[&str] = &[];

        to tells_that_no_redirect_was_set { equal(Some(FormRedirectRead { referer: false })) }

        when it_was_redirected_to_the_origin_of_the_request {
            let targets: &[&str] = &[OWN];
            to tells_that_the_redirect_was_set { equal(Some(FormRedirectRead { referer: true })) }
        }

        when it_was_redirected_to_another_origin {
            let targets: &[&str] = &[FOREIGN];
            to tells_that_the_redirect_was_set { equal(Some(FormRedirectRead { referer: true })) }
        }

        when it_was_redirected_twice {
            let targets: &[&str] = &[OWN, FOREIGN];
            to tells_that_the_redirect_was_set { equal(Some(FormRedirectRead { referer: true })) }
        }
    }
}
