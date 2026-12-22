//! Which `Referer` of a form post without JavaScript the service of a server
//! function keeps as the `Location` of its form redirect: by the HTTP version
//! and the target of the request, its `Host` field lines, the forwarding field
//! that it carries, the `WebAppConfig` of the application and the way that
//! configuration reaches the request. A kept `Referer` comes back as `302`
//! with `Location: /next`, a refused one as `200` without a `Location`; the
//! rule is the section "Form redirect" of the rustdoc of
//! `get_server_fn_service`. Over HTTP/1, ntex refuses some of the `Host` field
//! lines before the application; the last tables say which.
//!
//! `server_fn` 0.8.13 passes a `Referer` through `url::Url` before the
//! adapter reads it, so the forms of a `Location` that `url` rewrites (the
//! case of a scheme, userinfo, a value that does not parse) are specified on
//! `settle_form_redirect` in `src/server_fn/handlers_redirect_specs.rs`.

use crate::tests::support::{
    h2::H2Peer,
    http::{Call, Head},
    wire::{self, Framing, MemoryPeer},
};
use leptos::server;
use lets_expect::{AssertionError, AssertionResult, lets_expect};
use ntex::{
    SharedCfg,
    http::HttpServiceConfig,
    web::{App, ForwardedPolicy, WebAppConfig},
};
use server_fn::error::ServerFnError;
use std::cell::Cell;

thread_local! {
    /// How often the function ran on this thread.
    static RUNS: Cell<usize> = const { Cell::new(0) };
}

#[server(name = FormRedirectOrigin, prefix = "/api", endpoint = "form_redirect_origin", server = crate::NtexServerFnBackend)]
async fn form_redirect_origin() -> Result<(), ServerFnError> {
    RUNS.set(RUNS.get() + 1);
    Ok(())
}

/// The target of a request in origin-form.
const ORIGIN_FORM: &str = "/api/form_redirect_origin";

/// The target of a request in absolute-form, with the authority of [`HOST`].
const THE_AUTHORITY_OF_THE_HOST_LINE: &str = "http://example.test/api/form_redirect_origin";

/// The target of a request in absolute-form, with another authority than
/// [`HOST`].
const ANOTHER_AUTHORITY: &str = "http://uri.test/api/form_redirect_origin";

const TARGETS: [&str; 3] = [
    ORIGIN_FORM,
    THE_AUTHORITY_OF_THE_HOST_LINE,
    ANOTHER_AUTHORITY,
];

/// The `Host` value of a request.
const HOST: &str = "example.test";

/// A `Host` value that is not a `host[:port]`, as its port is out of range,
/// and that ntex hands on by default, as each of its bytes is one of a
/// `host[:port]`.
const NOT_A_HOST: &str = "example.test:65536";

/// The HTTP version of a request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Version {
    Http10,
    Http11,
    Http2,
}

/// The HTTP version of a request and the values of its `Host` field lines.
type Hosts = (Version, &'static [&'static str]);

const ONE_HOST: Hosts = (Version::Http11, &[HOST]);

/// Without a `Host` field line, ntex hands on a request over HTTP/1.0, and
/// refuses one over HTTP/1.1.
const NO_HOST: Hosts = (Version::Http10, &[]);

const NOT_A_HOST_LINE: Hosts = (Version::Http11, &[NOT_A_HOST]);

const HOSTS: [Hosts; 3] = [ONE_HOST, NO_HOST, NOT_A_HOST_LINE];

/// Two `Host` field lines, which ntex refuses over HTTP/1. The `:authority`
/// of the request is [`HOST`].
const TWO_HOST_LINES: Hosts = (Version::Http2, &[HOST, "other.test"]);

/// A forwarding field of a request: its name and its value.
type Field = Option<(&'static str, &'static str)>;

const X_FORWARDED_PROTO: Field = Some(("x-forwarded-proto", "https"));
const X_FORWARDED_HOST: Field = Some(("x-forwarded-host", "other.test"));
const X_FORWARDED_HOST_WITH_PORT_80: Field = Some(("x-forwarded-host", "other.test:80"));
const FORWARDED: Field = Some(("forwarded", "host=other.test;proto=https"));

/// The `WebAppConfig` that the application gives to its requests.
#[derive(Clone, Copy, Debug)]
enum Configuration {
    /// `WebAppConfig::new()`.
    Default,
    /// `WebAppConfig::new()` with `ForwardedPolicy::trust_all()`.
    TrustsForwarding,
    /// `WebAppConfig::new()` with `set_secure()`.
    Secure,
    /// `WebAppConfig::new()` with the host [`SITE`].
    NamesAHost,
}

/// The host of [`Configuration::NamesAHost`].
const SITE: &str = "site.test";

impl Configuration {
    fn web_app_config(self) -> WebAppConfig {
        match self {
            Self::Default => WebAppConfig::new(),
            Self::TrustsForwarding => {
                WebAppConfig::new().set_forwarded(ForwardedPolicy::trust_all())
            }
            Self::Secure => WebAppConfig::new().set_secure(),
            Self::NamesAHost => WebAppConfig::new().set_host(SITE.to_owned()),
        }
    }
}

/// A forwarding field of a request with the configuration of the
/// application that serves it.
type Forwarding = (Field, Configuration);

/// Each forwarding field under the default configuration, and no forwarding
/// field under a configuration that trusts them.
const NOT_TRUSTED: [Forwarding; 5] = [
    (None, Configuration::Default),
    (X_FORWARDED_PROTO, Configuration::Default),
    (X_FORWARDED_HOST, Configuration::Default),
    (FORWARDED, Configuration::Default),
    (None, Configuration::TrustsForwarding),
];

/// How the [`Configuration`] reaches the requests of the application.
#[derive(Clone, Copy, Debug)]
enum Wiring {
    /// `App::with_config`, over a listener whose `SharedCfg` has no
    /// `WebAppConfig`.
    Application,
    /// The `SharedCfg` of the listener, without `App::with_config`.
    Listener,
    /// The `SharedCfg` of the listener, under `App::with_config` of
    /// `WebAppConfig::new()`.
    ApplicationOverListener,
}

const WIRINGS: [Wiring; 2] = [Wiring::Application, Wiring::Listener];

/// The application that mounts `handle_server_fns` at `/api/{tail}*` and gets
/// `configuration` by `wiring`, served over HTTP/1 and over HTTP/2: a maker
/// of connections to each.
fn connectors(
    configuration: Configuration,
    wiring: Wiring,
) -> (impl Fn() -> MemoryPeer, impl Fn() -> H2Peer) {
    let (application, listener) = match wiring {
        Wiring::Application => (Some(configuration), None),
        Wiring::Listener => (None, Some(configuration)),
        Wiring::ApplicationOverListener => (Some(Configuration::Default), Some(configuration)),
    };
    let app = || {
        match application {
            Some(application) => App::new().with_config(application.web_app_config()),
            None => App::new(),
        }
        .route("/api/{tail}*", crate::handle_server_fns())
    };
    let shared = match listener {
        Some(listener) => SharedCfg::new("form-redirect-origin")
            .add(listener.web_app_config())
            .build(),
        None => SharedCfg::default(),
    };
    (
        MemoryPeer::connector(shared.clone(), app()),
        H2Peer::connector(shared, app()),
    )
}

/// The `Referer` values of a form post: a path, and `/next` at each scheme
/// and each host that a request of this module or a configuration names.
const CANDIDATES: [&str; 9] = [
    "/next",
    "http://example.test/next",
    "https://example.test/next",
    "http://uri.test/next",
    "https://uri.test/next",
    "http://other.test/next",
    "https://other.test/next",
    "http://localhost:8080/next",
    "https://localhost:8080/next",
];

/// [`CANDIDATES`] and `/next` at the host [`SITE`].
const CANDIDATES_AND_THE_SITE: [&str; 10] = [
    "/next",
    "http://example.test/next",
    "https://example.test/next",
    "http://uri.test/next",
    "https://uri.test/next",
    "http://other.test/next",
    "https://other.test/next",
    "http://localhost:8080/next",
    "https://localhost:8080/next",
    "http://site.test/next",
];

/// The requests of a table: the product of their targets, versions with
/// `Host` field lines, forwarding and the wirings of the configuration.
#[derive(Clone, Copy)]
struct Requests {
    targets: &'static [&'static str],
    hosts: &'static [Hosts],
    forwarding: &'static [Forwarding],
    wirings: &'static [Wiring],
}

/// Each request of a table, with the `Referer` values that the form redirect
/// keeps for it.
type Kept = Vec<(String, Vec<String>)>;

/// The head of the answer over `peer` to `call`, sent in `version`.
async fn head_over_http_1(mut peer: MemoryPeer, call: &Call, version: wire::Version) -> Head {
    peer.send(&wire::request_with_host_lines_as_given(
        call,
        version,
        Framing::ContentLength,
    ));
    peer.response(call).await.head
}

/// Each request of `requests`, with those of `candidates` that the answer to
/// a form post of it with that `Referer` keeps, in the order of
/// `candidates`. An answer that is neither `302` with `Location: /next` nor
/// `200` without a `Location` is listed as `<candidate> -> <answer>`.
async fn kept(requests: Requests, candidates: &'static [&'static str]) -> Kept {
    let mut kept = Vec::new();
    for (field, configuration) in requests.forwarding {
        for wiring in requests.wirings {
            let (http_1, http_2) = connectors(*configuration, *wiring);
            for target in requests.targets {
                for (version, hosts) in requests.hosts {
                    let mut referers = Vec::new();
                    for candidate in candidates {
                        let mut call = Call::post(*target);
                        for host in *hosts {
                            call = call.header("host", host);
                        }
                        if let Some((name, value)) = field {
                            call = call.header(name, value);
                        }
                        let call = call
                            .header("accept", "text/html")
                            .header("content-type", "application/x-www-form-urlencoded")
                            .header("referer", candidate)
                            .body([Vec::new()]);
                        let head = match version {
                            Version::Http10 => {
                                head_over_http_1(http_1(), &call, wire::Version::Http10).await
                            }
                            Version::Http11 => {
                                head_over_http_1(http_1(), &call, wire::Version::Http11).await
                            }
                            Version::Http2 => http_2().response(&call).await.head,
                        };
                        let location = head.values("location");
                        match (head.status, location.as_slice()) {
                            (302, [b"/next"]) => referers.push((*candidate).to_owned()),
                            (200, []) => {}
                            (status, location) => referers.push(format!(
                                "{candidate} -> {status} {:?}",
                                location
                                    .iter()
                                    .map(|value| String::from_utf8_lossy(value))
                                    .collect::<Vec<_>>()
                            )),
                        }
                    }
                    let request = format!(
                        "{version:?} {target} hosts={hosts:?} field={field:?} {configuration:?} {wiring:?}"
                    );
                    kept.push((request, referers));
                }
            }
        }
    }
    kept
}

/// The form redirect keeps `expected`, and no other candidate, for each
/// request; the failure names each request for which it keeps another list.
fn each_keep(expected: &'static [&'static str]) -> impl Fn(&Kept) -> AssertionResult {
    move |kept| {
        let others = kept
            .iter()
            .filter(|(_, referers)| {
                referers
                    .iter()
                    .map(String::as_str)
                    .ne(expected.iter().copied())
            })
            .map(|(request, referers)| format!("{request}: {referers:?}"))
            .collect::<Vec<_>>();
        if others.is_empty() {
            Ok(())
        } else {
            Err(AssertionError::new(others))
        }
    }
}

lets_expect! {
    expect(crate::tests::support::runtime::run(move || kept(Requests { targets, hosts, forwarding, wirings }, candidates))) as the_referers_that_a_form_redirect_keeps {
        let targets: &'static [&'static str] = &[ORIGIN_FORM];
        let hosts: &'static [Hosts] = &[ONE_HOST];
        let forwarding: &'static [Forwarding] = &NOT_TRUSTED;
        let wirings: &'static [Wiring] = &WIRINGS;
        let candidates: &'static [&'static str] = &CANDIDATES;

        to keeps_a_referer_of_the_host_line { each_keep(&["/next", "http://example.test/next"]) }
        when the_request_has_no_host_line {
            let hosts: &'static [Hosts] = &[NO_HOST];
            to keeps_a_referer_of_the_host_of_the_configuration { each_keep(&["/next", "http://localhost:8080/next"]) }
        }
        when the_host_line_is_not_a_host_and_port {
            let hosts: &'static [Hosts] = &[NOT_A_HOST_LINE];
            to keeps_a_referer_of_the_host_of_the_configuration { each_keep(&["/next", "http://localhost:8080/next"]) }
        }
        when the_host_line_names_port_80 {
            let hosts: &'static [Hosts] = &[(Version::Http11, &["example.test:80"])];
            to keeps_a_referer_of_the_host_without_the_port { each_keep(&["/next", "http://example.test/next"]) }
        }
        when the_host_line_names_port_443 {
            let hosts: &'static [Hosts] = &[(Version::Http11, &["example.test:443"])];
            to keeps_only_a_referer_that_is_a_path { each_keep(&["/next"]) }
        }
        when the_request_has_two_host_lines {
            let hosts: &'static [Hosts] = &[TWO_HOST_LINES];
            to keeps_only_a_referer_that_is_a_path { each_keep(&["/next"]) }
        }
        when the_request_has_an_authority_of_http_2 {
            let hosts: &'static [Hosts] = &[
                (Version::Http2, &[]),
                (Version::Http2, &["uri.test"]),
                (Version::Http2, &["user@example.test"]),
                (Version::Http2, &[""]),
            ];
            to keeps_a_referer_of_that_authority_and_not_of_a_host_line { each_keep(&["/next", "http://example.test/next"]) }
        }
        when the_target_has_the_authority_of_the_host_line {
            let targets: &'static [&'static str] = &[THE_AUTHORITY_OF_THE_HOST_LINE];
            let hosts: &'static [Hosts] = &HOSTS;
            to keeps_a_referer_of_that_authority { each_keep(&["/next", "http://example.test/next"]) }
        }
        when the_target_has_another_authority {
            let targets: &'static [&'static str] = &[ANOTHER_AUTHORITY];
            let hosts: &'static [Hosts] = &HOSTS;
            to keeps_a_referer_of_the_authority_of_the_target { each_keep(&["/next", "http://uri.test/next"]) }
        }
        when the_configuration_trusts_x_forwarded_proto {
            let forwarding: &'static [Forwarding] = &[(X_FORWARDED_PROTO, Configuration::TrustsForwarding)];
            to keeps_a_referer_of_the_forwarded_scheme_and_the_host_line { each_keep(&["/next", "https://example.test/next"]) }
            when the_request_has_no_host_line {
                let hosts: &'static [Hosts] = &[NO_HOST];
                to keeps_a_referer_of_the_forwarded_scheme_and_the_host_of_the_configuration { each_keep(&["/next", "https://localhost:8080/next"]) }
            }
            when the_host_line_is_not_a_host_and_port {
                let hosts: &'static [Hosts] = &[NOT_A_HOST_LINE];
                to keeps_a_referer_of_the_forwarded_scheme_and_the_host_of_the_configuration { each_keep(&["/next", "https://localhost:8080/next"]) }
            }
            when the_host_line_names_port_443 {
                let hosts: &'static [Hosts] = &[(Version::Http11, &["example.test:443"])];
                to keeps_a_referer_of_the_forwarded_scheme_and_the_host_without_the_port { each_keep(&["/next", "https://example.test/next"]) }
            }
            when the_host_line_names_port_80 {
                let hosts: &'static [Hosts] = &[(Version::Http11, &["example.test:80"])];
                to keeps_only_a_referer_that_is_a_path { each_keep(&["/next"]) }
            }
            when the_request_has_two_host_lines {
                let hosts: &'static [Hosts] = &[TWO_HOST_LINES];
                to keeps_only_a_referer_that_is_a_path { each_keep(&["/next"]) }
            }
            when the_target_has_the_authority_of_the_host_line {
                let targets: &'static [&'static str] = &[THE_AUTHORITY_OF_THE_HOST_LINE];
                let hosts: &'static [Hosts] = &HOSTS;
                to keeps_a_referer_of_the_forwarded_scheme_and_that_authority { each_keep(&["/next", "https://example.test/next"]) }
            }
            when the_target_has_another_authority {
                let targets: &'static [&'static str] = &[ANOTHER_AUTHORITY];
                let hosts: &'static [Hosts] = &HOSTS;
                to keeps_a_referer_of_the_forwarded_scheme_and_the_authority_of_the_target { each_keep(&["/next", "https://uri.test/next"]) }
            }
        }
        when the_configuration_trusts_x_forwarded_host {
            let forwarding: &'static [Forwarding] = &[(X_FORWARDED_HOST, Configuration::TrustsForwarding)];
            let targets: &'static [&'static str] = &TARGETS;
            let hosts: &'static [Hosts] = &HOSTS;
            to keeps_a_referer_of_the_forwarded_host { each_keep(&["/next", "http://other.test/next"]) }
            when the_field_names_port_80 {
                let forwarding: &'static [Forwarding] = &[(X_FORWARDED_HOST_WITH_PORT_80, Configuration::TrustsForwarding)];
                to keeps_a_referer_of_the_forwarded_host_without_the_port { each_keep(&["/next", "http://other.test/next"]) }
            }
            when the_request_has_two_host_lines {
                let targets: &'static [&'static str] = &[ORIGIN_FORM];
                let hosts: &'static [Hosts] = &[TWO_HOST_LINES];
                to keeps_only_a_referer_that_is_a_path { each_keep(&["/next"]) }
            }
        }
        when the_configuration_trusts_forwarded {
            let forwarding: &'static [Forwarding] = &[(FORWARDED, Configuration::TrustsForwarding)];
            let targets: &'static [&'static str] = &TARGETS;
            let hosts: &'static [Hosts] = &HOSTS;
            to keeps_a_referer_of_the_forwarded_scheme_and_host { each_keep(&["/next", "https://other.test/next"]) }
            when the_request_has_two_host_lines {
                let targets: &'static [&'static str] = &[ORIGIN_FORM];
                let hosts: &'static [Hosts] = &[TWO_HOST_LINES];
                to keeps_only_a_referer_that_is_a_path { each_keep(&["/next"]) }
            }
        }
        when the_configuration_is_secure {
            let forwarding: &'static [Forwarding] = &[(None, Configuration::Secure)];
            to keeps_a_referer_of_https_and_the_host_line { each_keep(&["/next", "https://example.test/next"]) }
        }
        when the_configuration_names_a_host {
            let forwarding: &'static [Forwarding] = &[(None, Configuration::NamesAHost)];
            let hosts: &'static [Hosts] = &[NO_HOST];
            let candidates: &'static [&'static str] = &CANDIDATES_AND_THE_SITE;
            to keeps_a_referer_of_that_host_without_a_host_line { each_keep(&["/next", "http://site.test/next"]) }
        }
        when the_application_gives_a_configuration_over_the_one_of_the_listener {
            let forwarding: &'static [Forwarding] = &[(X_FORWARDED_HOST, Configuration::TrustsForwarding)];
            let wirings: &'static [Wiring] = &[Wiring::ApplicationOverListener];
            to keeps_a_referer_of_the_host_line_by_the_configuration_of_the_application { each_keep(&["/next", "http://example.test/next"]) }
        }
    }
}

/// The requests over HTTP/1 of a table about the `Host` field: the product
/// of their versions, targets and `Host` field lines.
#[derive(Clone, Copy)]
struct HostRequests {
    versions: &'static [wire::Version],
    targets: &'static [&'static str],
    hosts: &'static [&'static [&'static str]],
}

const HTTP_1: [wire::Version; 2] = [wire::Version::Http10, wire::Version::Http11];

/// The targets of [`TARGETS`] with an authority.
const WITH_AN_AUTHORITY: [&str; 2] = [THE_AUTHORITY_OF_THE_HOST_LINE, ANOTHER_AUTHORITY];

/// `Host` field lines with a byte that no `host[:port]` has: userinfo, a
/// path, a space and text outside ASCII.
const BYTES_OF_NO_HOST: [&[&str]; 4] = [
    &["user@example.test"],
    &["example.test/next"],
    &["example.test other.test"],
    &["ex\u{e4}mple.test"],
];

/// `Host` field lines that are not a `host[:port]` although each of their
/// bytes is one of it: a port out of range, a port that is no number and an
/// address without its end.
const SYNTAX_OF_NO_HOST: [&[&str]; 3] = [&[NOT_A_HOST], &["example.test:http"], &["[::1"]];

/// What became of a form post.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Outcome {
    /// `400` without a `Cache-Control` and with an empty body, from a
    /// connection that answers no request after it; the function did not run.
    RefusedByNtex,
    /// `200` from the function, which ran once.
    Served,
    /// Another outcome, described.
    Other(String),
}

/// What becomes of a form post of each of `requests` at a listener whose
/// `HttpServiceConfig` is `config`.
fn outcomes(requests: HostRequests, config: HttpServiceConfig) -> Vec<(String, Outcome)> {
    crate::tests::support::runtime::run(move || async move {
        let connect = MemoryPeer::connector(
            SharedCfg::new("host-lines").add(config).build(),
            App::new().route("/api/{tail}*", crate::handle_server_fns()),
        );
        let mut outcomes = Vec::new();
        for version in requests.versions {
            for target in requests.targets {
                for hosts in requests.hosts {
                    let call = hosts
                        .iter()
                        .fold(Call::post(*target), |call, host| call.header("host", host))
                        .header("content-type", "application/x-www-form-urlencoded")
                        .body([Vec::new()]);
                    let bytes = wire::request_with_host_lines_as_given(
                        &call,
                        *version,
                        Framing::ContentLength,
                    );
                    let runs = RUNS.get();
                    let mut peer = connect();
                    peer.send(&bytes);
                    let response = peer.response(&call).await;
                    let runs = RUNS.get() - runs;
                    peer.send(&bytes);
                    let ended = peer.written_while_settling().await.is_empty();
                    let status = response.head.status;
                    let cache_control = response.head.field("cache-control");
                    let empty = response.body == wire::Body::Complete(Vec::new());
                    let outcome = match (status, &cache_control, empty, runs, ended) {
                        (400, None, true, 0, true) => Outcome::RefusedByNtex,
                        (200, _, _, 1, _) => Outcome::Served,
                        seen => Outcome::Other(format!("{seen:?}")),
                    };
                    outcomes.push((format!("{version:?} {target} hosts={hosts:?}"), outcome));
                }
            }
        }
        outcomes
    })
}

/// Each request has the outcome `expected`; the failure names each that has
/// another.
fn each_be(expected: Outcome) -> impl Fn(&Vec<(String, Outcome)>) -> AssertionResult {
    move |outcomes| {
        let others = outcomes
            .iter()
            .filter(|(_, outcome)| *outcome != expected)
            .map(|(request, outcome)| format!("{request}: {outcome:?}"))
            .collect::<Vec<_>>();
        if others.is_empty() && !outcomes.is_empty() {
            Ok(())
        } else {
            Err(AssertionError::new(others))
        }
    }
}

lets_expect! {
    expect(outcomes(HostRequests { versions, targets, hosts }, config)) as the_outcomes_of_form_posts_over_http_1_by_their_host_lines {
        let versions: &'static [wire::Version] = &HTTP_1;
        let targets: &'static [&'static str] = &TARGETS;
        let hosts: &'static [&'static [&'static str]] = &[&[HOST]];
        let config = HttpServiceConfig::new();

        to are_answers_of_the_function { each_be(Outcome::Served) }
        when there_is_no_line {
            let hosts: &'static [&'static [&'static str]] = &[&[]];
            let versions: &'static [wire::Version] = &[wire::Version::Http11];
            to are_refusals_of_ntex { each_be(Outcome::RefusedByNtex) }
            when the_version_is_http_10 {
                let versions: &'static [wire::Version] = &[wire::Version::Http10];
                to are_answers_of_the_function { each_be(Outcome::Served) }
            }
        }
        when there_are_two_lines {
            let hosts: &'static [&'static [&'static str]] = &[&[HOST, HOST], &[HOST, "other.test"]];
            to are_refusals_of_ntex { each_be(Outcome::RefusedByNtex) }
        }
        when the_value_is_empty {
            let hosts: &'static [&'static [&'static str]] = &[&[""]];
            let targets: &'static [&'static str] = &[ORIGIN_FORM];
            to are_refusals_of_ntex { each_be(Outcome::RefusedByNtex) }
            when the_target_has_an_authority {
                let targets: &'static [&'static str] = &WITH_AN_AUTHORITY;
                to are_answers_of_the_function { each_be(Outcome::Served) }
            }
        }
        when the_value_has_a_byte_that_no_host_has {
            let hosts: &'static [&'static [&'static str]] = &BYTES_OF_NO_HOST;
            to are_refusals_of_ntex { each_be(Outcome::RefusedByNtex) }
        }
        when the_value_has_the_bytes_of_a_host_and_not_its_syntax {
            let hosts: &'static [&'static [&'static str]] = &SYNTAX_OF_NO_HOST;
            to are_answers_of_the_function { each_be(Outcome::Served) }
        }
        when the_listener_turns_on_the_validation_of_the_host {
            let config = HttpServiceConfig::new().set_host_validation(true);
            to are_answers_of_the_function { each_be(Outcome::Served) }
            when there_is_no_line_in_http_10 {
                let hosts: &'static [&'static [&'static str]] = &[&[]];
                let versions: &'static [wire::Version] = &[wire::Version::Http10];
                to are_answers_of_the_function { each_be(Outcome::Served) }
            }
            when the_value_is_empty_and_the_target_has_an_authority {
                let hosts: &'static [&'static [&'static str]] = &[&[""]];
                let targets: &'static [&'static str] = &WITH_AN_AUTHORITY;
                to are_answers_of_the_function { each_be(Outcome::Served) }
            }
            when the_value_has_the_bytes_of_a_host_and_not_its_syntax {
                let hosts: &'static [&'static [&'static str]] = &SYNTAX_OF_NO_HOST;
                to are_refusals_of_ntex { each_be(Outcome::RefusedByNtex) }
            }
        }
    }
}
