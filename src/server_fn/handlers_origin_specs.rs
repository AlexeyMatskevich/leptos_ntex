//! Whether [`same_origin_location`] takes an absolute `Location` for one of
//! the origin of a request when the two spell its port differently: by the
//! scheme and the host of the origin, the spelling of the port on the side
//! of the origin and on the side of the `Location`, and the other parts of
//! the authority of the `Location`.

use super::*;
use lets_expect::{AssertionError, AssertionResult, lets_expect};

/// The scheme of an origin, the host of that origin, and a `Location` value.
type Case = (String, String, String);

/// Each scheme with a default port, that port, and the default port of the
/// other scheme.
const SCHEMES: [(&str, &str, &str); 2] = [("http", "80", "443"), ("https", "443", "80")];

/// A host name and an IPv6 literal, whose colons are not a port.
const HOSTS: [&str; 2] = ["example.test", "[::1]"];

/// Each spelling of the default port `port` as the end of an authority, by
/// RFC 9110 §4.2.3 and RFC 3986 §3.2.3 and §6.2.3: no port, an empty port,
/// the number, and the number with a leading zero.
fn spellings_of(port: &str) -> [String; 4] {
    [
        String::new(),
        ":".to_owned(),
        format!(":{port}"),
        format!(":0{port}"),
    ]
}

/// Ports other than the default port of a scheme, as the end of an
/// authority: the default port `other` of the other scheme, that number with
/// a leading zero, and `8080`.
fn ports_other_than_the_default(other: &str) -> [String; 3] {
    [
        format!(":{other}"),
        format!(":0{other}"),
        ":8080".to_owned(),
    ]
}

fn case(scheme: &str, host: &str, location: &str) -> Case {
    (scheme.to_owned(), host.to_owned(), location.to_owned())
}

/// An origin and a `Location` of `/next` at that origin, for each pair of
/// spellings of the default port on its two sides, and in upper case.
fn one_port_in_two_spellings() -> Vec<Case> {
    let mut cases = Vec::new();
    for (scheme, port, _) in SCHEMES {
        for host in HOSTS {
            for of_the_origin in spellings_of(port) {
                for of_the_location in spellings_of(port) {
                    cases.push(case(
                        scheme,
                        &format!("{host}{of_the_origin}"),
                        &format!("{scheme}://{host}{of_the_location}/next"),
                    ));
                }
            }
        }
    }
    cases.push(case(
        "HTTPS",
        "example.test:443",
        "https://example.test/next",
    ));
    cases.push(case("http", "Example.Test:80", "http://example.test/next"));
    cases
}

/// An origin and a `Location` of `/next` at another port, with the default
/// port on one side and another port on the other, in both orders; and at
/// another host or scheme than that origin, or with userinfo.
fn another_origin() -> Vec<Case> {
    let mut cases = Vec::new();
    for (scheme, port, other) in SCHEMES {
        for host in HOSTS {
            for default in spellings_of(port) {
                for another in ports_other_than_the_default(other) {
                    cases.push(case(
                        scheme,
                        &format!("{host}{default}"),
                        &format!("{scheme}://{host}{another}/next"),
                    ));
                    cases.push(case(
                        scheme,
                        &format!("{host}{another}"),
                        &format!("{scheme}://{host}{default}/next"),
                    ));
                }
            }
        }
    }
    cases.push(case(
        "http",
        "example.test:80",
        "http://user@example.test/next",
    ));
    cases.push(case("http", "example.test:80", "http://other.test/next"));
    cases.push(case(
        "http",
        "example.test:80",
        "https://example.test:80/next",
    ));
    cases.push(case("http", "[::1]", "http://[::180]/next"));
    cases
}

/// Each case of `cases`, with the reference that [`same_origin_location`]
/// names for its `Location` against its origin.
fn named_against(cases: &[Case]) -> Vec<(String, Option<String>)> {
    cases
        .iter()
        .map(|(scheme, host, location)| {
            let origin = Origin {
                scheme: scheme.clone(),
                host: host.clone(),
            };
            let named =
                same_origin_location(Some(&origin), &HeaderValue::from_str(location).unwrap())
                    .map(|value| crate::tests::support::http::value_text(&value));
            (format!("{scheme} {host} <- {location}"), named)
        })
        .collect()
}

/// Each case names `expected`; the failure names each case that names
/// another reference.
fn each_name(
    expected: Option<&'static str>,
) -> impl Fn(&Vec<(String, Option<String>)>) -> AssertionResult {
    move |named| {
        let others = named
            .iter()
            .filter(|(_, reference)| reference.as_deref() != expected)
            .map(|(case, reference)| format!("{case}: {reference:?}"))
            .collect::<Vec<_>>();
        if others.is_empty() {
            Ok(())
        } else {
            Err(AssertionError::new(others))
        }
    }
}

lets_expect! {
    expect(named_against(&cases)) as a_location_of_another_spelling_of_the_port {
        let cases = one_port_in_two_spellings();
        to names_the_path_of_the_location { each_name(Some("/next")) }
        when the_ports_differ {
            let cases = another_origin();
            to names_no_reference { each_name(None) }
        }
    }
}
