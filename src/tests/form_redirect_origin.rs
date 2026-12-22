//! Which `Referer` of a form post without JavaScript the service of a server
//! function keeps as the `Location` of its form redirect, over HTTP/1.1: by
//! the target of the request, its `Host` field lines, the forwarding field
//! that it carries, the `WebAppConfig` of the application and the way that
//! configuration reaches the request. A kept `Referer` comes back as `302`
//! with `Location: /next`, a refused one as `200` without a `Location`; the
//! rule is the section "Form redirect" of the rustdoc of
//! `get_server_fn_service`.
//!
//! `server_fn` 0.8.13 passes a `Referer` through `url::Url` before the
//! adapter reads it, so the forms of a `Location` that `url` rewrites (the
//! case of a scheme, userinfo, a value that does not parse) are specified on
//! `settle_form_redirect` in `src/server_fn/handlers_redirect_specs.rs`.

use crate::tests::support::{
    http::Call,
    wire::{self, Framing, MemoryPeer, Version},
};
use leptos::server;
use lets_expect::{AssertionError, AssertionResult, lets_expect};
use ntex::{
    SharedCfg,
    web::{App, ForwardedPolicy, WebAppConfig},
};
use server_fn::error::ServerFnError;

#[server(name = FormRedirectOrigin, prefix = "/api", endpoint = "form_redirect_origin", server = crate::NtexServerFnBackend)]
async fn form_redirect_origin() -> Result<(), ServerFnError> {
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

/// A `Host` value that is not a `host[:port]`.
const NOT_A_HOST: &str = "user@example.test";

/// The `Host` field lines of a request with [`HOST`], of one without a
/// `Host` field line, and of one with [`NOT_A_HOST`].
const HOSTS: [&[&str]; 3] = [&[HOST], &[], &[NOT_A_HOST]];

/// The `Host` field lines of a request with [`HOST`] and another host.
const TWO_HOST_LINES: &[&str] = &[HOST, "other.test"];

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

/// A maker of connections to the application that mounts
/// `handle_server_fns` at `/api/{tail}*` and gets `configuration` by
/// `wiring`.
fn connector(configuration: Configuration, wiring: Wiring) -> impl Fn() -> MemoryPeer {
    let (application, listener) = match wiring {
        Wiring::Application => (Some(configuration.web_app_config()), None),
        Wiring::Listener => (None, Some(configuration.web_app_config())),
        Wiring::ApplicationOverListener => (
            Some(WebAppConfig::new()),
            Some(configuration.web_app_config()),
        ),
    };
    let app = match application {
        Some(config) => App::new().with_config(config),
        None => App::new(),
    }
    .route("/api/{tail}*", crate::handle_server_fns());
    let shared = match listener {
        Some(config) => SharedCfg::new("form-redirect-origin").add(config).build(),
        None => SharedCfg::default(),
    };
    MemoryPeer::connector(shared, app)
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

/// The requests of a table: the product of their targets, `Host` field
/// lines, forwarding and the wirings of the configuration.
#[derive(Clone, Copy)]
struct Requests {
    targets: &'static [&'static str],
    hosts: &'static [&'static [&'static str]],
    forwarding: &'static [Forwarding],
    wirings: &'static [Wiring],
}

/// Each request of a table, with the `Referer` values that the form redirect
/// keeps for it.
type Kept = Vec<(String, Vec<String>)>;

/// Each request of `requests`, with those of `candidates` that the answer to
/// a form post of it with that `Referer` keeps, in the order of
/// `candidates`. An answer that is neither `302` with `Location: /next` nor
/// `200` without a `Location` is listed as `<candidate> -> <answer>`.
async fn kept(requests: Requests, candidates: &'static [&'static str]) -> Kept {
    let mut kept = Vec::new();
    for (field, configuration) in requests.forwarding {
        for wiring in requests.wirings {
            let connect = connector(*configuration, *wiring);
            for target in requests.targets {
                for hosts in requests.hosts {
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
                        let mut peer = connect();
                        peer.send(&wire::request_with_host_lines_as_given(
                            &call,
                            Version::Http11,
                            Framing::ContentLength,
                        ));
                        let head = peer.response(&call).await.head;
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
                        "{target} hosts={hosts:?} field={field:?} {configuration:?} {wiring:?}"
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
        let hosts: &'static [&'static [&'static str]] = &[&[HOST]];
        let forwarding: &'static [Forwarding] = &NOT_TRUSTED;
        let wirings: &'static [Wiring] = &WIRINGS;
        let candidates: &'static [&'static str] = &CANDIDATES;

        to keeps_a_referer_of_the_host_line { each_keep(&["/next", "http://example.test/next"]) }
        when the_request_has_no_host_line {
            let hosts: &'static [&'static [&'static str]] = &[&[]];
            to keeps_a_referer_of_the_host_of_the_configuration { each_keep(&["/next", "http://localhost:8080/next"]) }
        }
        when the_host_line_is_not_a_host_and_port {
            let hosts: &'static [&'static [&'static str]] = &[&[NOT_A_HOST]];
            to keeps_a_referer_of_the_host_of_the_configuration { each_keep(&["/next", "http://localhost:8080/next"]) }
        }
        when the_host_line_names_port_80 {
            let hosts: &'static [&'static [&'static str]] = &[&["example.test:80"]];
            to keeps_a_referer_of_the_host_without_the_port { each_keep(&["/next", "http://example.test/next"]) }
        }
        when the_host_line_names_port_443 {
            let hosts: &'static [&'static [&'static str]] = &[&["example.test:443"]];
            to keeps_only_a_referer_that_is_a_path { each_keep(&["/next"]) }
        }
        when the_request_has_two_host_lines {
            let hosts: &'static [&'static [&'static str]] = &[TWO_HOST_LINES];
            to keeps_only_a_referer_that_is_a_path { each_keep(&["/next"]) }
        }
        when the_target_has_the_authority_of_the_host_line {
            let targets: &'static [&'static str] = &[THE_AUTHORITY_OF_THE_HOST_LINE];
            let hosts: &'static [&'static [&'static str]] = &HOSTS;
            to keeps_a_referer_of_that_authority { each_keep(&["/next", "http://example.test/next"]) }
        }
        when the_target_has_another_authority {
            let targets: &'static [&'static str] = &[ANOTHER_AUTHORITY];
            let hosts: &'static [&'static [&'static str]] = &HOSTS;
            to keeps_a_referer_of_the_authority_of_the_target { each_keep(&["/next", "http://uri.test/next"]) }
        }
        when the_configuration_trusts_x_forwarded_proto {
            let forwarding: &'static [Forwarding] = &[(X_FORWARDED_PROTO, Configuration::TrustsForwarding)];
            to keeps_a_referer_of_the_forwarded_scheme_and_the_host_line { each_keep(&["/next", "https://example.test/next"]) }
            when the_request_has_no_host_line {
                let hosts: &'static [&'static [&'static str]] = &[&[]];
                to keeps_a_referer_of_the_forwarded_scheme_and_the_host_of_the_configuration { each_keep(&["/next", "https://localhost:8080/next"]) }
            }
            when the_host_line_is_not_a_host_and_port {
                let hosts: &'static [&'static [&'static str]] = &[&[NOT_A_HOST]];
                to keeps_a_referer_of_the_forwarded_scheme_and_the_host_of_the_configuration { each_keep(&["/next", "https://localhost:8080/next"]) }
            }
            when the_host_line_names_port_443 {
                let hosts: &'static [&'static [&'static str]] = &[&["example.test:443"]];
                to keeps_a_referer_of_the_forwarded_scheme_and_the_host_without_the_port { each_keep(&["/next", "https://example.test/next"]) }
            }
            when the_host_line_names_port_80 {
                let hosts: &'static [&'static [&'static str]] = &[&["example.test:80"]];
                to keeps_only_a_referer_that_is_a_path { each_keep(&["/next"]) }
            }
            when the_request_has_two_host_lines {
                let hosts: &'static [&'static [&'static str]] = &[TWO_HOST_LINES];
                to keeps_only_a_referer_that_is_a_path { each_keep(&["/next"]) }
            }
            when the_target_has_the_authority_of_the_host_line {
                let targets: &'static [&'static str] = &[THE_AUTHORITY_OF_THE_HOST_LINE];
                let hosts: &'static [&'static [&'static str]] = &HOSTS;
                to keeps_a_referer_of_the_forwarded_scheme_and_that_authority { each_keep(&["/next", "https://example.test/next"]) }
            }
            when the_target_has_another_authority {
                let targets: &'static [&'static str] = &[ANOTHER_AUTHORITY];
                let hosts: &'static [&'static [&'static str]] = &HOSTS;
                to keeps_a_referer_of_the_forwarded_scheme_and_the_authority_of_the_target { each_keep(&["/next", "https://uri.test/next"]) }
            }
        }
        when the_configuration_trusts_x_forwarded_host {
            let forwarding: &'static [Forwarding] = &[(X_FORWARDED_HOST, Configuration::TrustsForwarding)];
            let targets: &'static [&'static str] = &TARGETS;
            let hosts: &'static [&'static [&'static str]] = &HOSTS;
            to keeps_a_referer_of_the_forwarded_host { each_keep(&["/next", "http://other.test/next"]) }
            when the_field_names_port_80 {
                let forwarding: &'static [Forwarding] = &[(X_FORWARDED_HOST_WITH_PORT_80, Configuration::TrustsForwarding)];
                to keeps_a_referer_of_the_forwarded_host_without_the_port { each_keep(&["/next", "http://other.test/next"]) }
            }
            when the_request_has_two_host_lines {
                let targets: &'static [&'static str] = &[ORIGIN_FORM];
                let hosts: &'static [&'static [&'static str]] = &[TWO_HOST_LINES];
                to keeps_only_a_referer_that_is_a_path { each_keep(&["/next"]) }
            }
        }
        when the_configuration_trusts_forwarded {
            let forwarding: &'static [Forwarding] = &[(FORWARDED, Configuration::TrustsForwarding)];
            let targets: &'static [&'static str] = &TARGETS;
            let hosts: &'static [&'static [&'static str]] = &HOSTS;
            to keeps_a_referer_of_the_forwarded_scheme_and_host { each_keep(&["/next", "https://other.test/next"]) }
            when the_request_has_two_host_lines {
                let targets: &'static [&'static str] = &[ORIGIN_FORM];
                let hosts: &'static [&'static [&'static str]] = &[TWO_HOST_LINES];
                to keeps_only_a_referer_that_is_a_path { each_keep(&["/next"]) }
            }
        }
        when the_configuration_is_secure {
            let forwarding: &'static [Forwarding] = &[(None, Configuration::Secure)];
            to keeps_a_referer_of_https_and_the_host_line { each_keep(&["/next", "https://example.test/next"]) }
        }
        when the_configuration_names_a_host {
            let forwarding: &'static [Forwarding] = &[(None, Configuration::NamesAHost)];
            let hosts: &'static [&'static [&'static str]] = &[&[]];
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
