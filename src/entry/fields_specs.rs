use super::*;
use crate::tests::support::http::{field_lines, fields};
use lets_expect::*;
use ntex::http::header;

use FieldClass::{Application, Content, Freshness, Selection};
use Merge::{Append, ReplaceList, ReplaceOne};

/// Response header fields of the HTTP transport and of the WebSocket
/// handshake, with the text that defines each.
///
/// The section "Header fields" of the rustdoc of `ResponseOptions` names
/// these fields, or the prefix of their names, as the fields that join no
/// response; that section is revised with this table.
const PROTOCOL: &[(&str, &str)] = &[
    ("connection", "RFC 9110 §7.6.1"),
    ("keep-alive", "RFC 9110 §7.6.1, a connection-specific field"),
    (
        "proxy-connection",
        "RFC 9110 §7.6.1, a connection-specific field",
    ),
    ("te", "RFC 9110 §10.1.4"),
    ("trailer", "RFC 9110 §6.6.2"),
    ("transfer-encoding", "RFC 9112 §6.1"),
    ("upgrade", "RFC 9110 §7.8"),
    ("content-length", "RFC 9110 §8.6"),
    ("sec-websocket-accept", "RFC 6455 §11.3.3"),
    ("sec-websocket-protocol", "RFC 6455 §11.3.4"),
    ("sec-websocket-extensions", "RFC 6455 §11.3.2"),
    ("sec-websocket-version", "RFC 6455 §11.3.5"),
];

/// Response header fields that join a response, each with its class, its merge
/// and the text that defines the field. Of the merge, that text gives only
/// whether each value set is kept ([`ReplaceList`] or [`Append`]), as for a
/// field defined as a list of values and for `Set-Cookie`, or only the last
/// ([`ReplaceOne`]), as for a field defined as one value.
///
/// The class, and whether the values set go in place of the values of the
/// response ([`ReplaceList`]) or after them ([`Append`]), are the rule of the
/// adapter: the section "Header fields" of the rustdoc of `ResponseOptions`
/// gives each of these names this class and this merge, by name, by the prefix
/// `Content-` or as "each other field"; that section is revised with this
/// table.
const CAPTURED: &[(&str, FieldClass, Merge, &str)] = &[
    ("content-type", Content, ReplaceOne, "RFC 9110 §8.3"),
    ("content-encoding", Content, ReplaceList, "RFC 9110 §8.4"),
    ("content-range", Content, ReplaceOne, "RFC 9110 §14.4"),
    ("accept-ranges", Content, ReplaceList, "RFC 9110 §14.3"),
    ("etag", Content, ReplaceOne, "RFC 9110 §8.8.3"),
    ("last-modified", Content, ReplaceOne, "RFC 9110 §8.8.2"),
    ("content-digest", Content, ReplaceList, "RFC 9530 §2"),
    ("digest", Content, ReplaceList, "RFC 3230 §4.3.2"),
    ("content-language", Selection, ReplaceList, "RFC 9110 §8.5"),
    ("content-location", Selection, ReplaceOne, "RFC 9110 §8.7"),
    (
        "content-disposition",
        Selection,
        ReplaceOne,
        "RFC 6266 §4.1",
    ),
    ("repr-digest", Selection, ReplaceList, "RFC 9530 §3"),
    ("cache-control", Freshness, ReplaceList, "RFC 9111 §5.2"),
    ("expires", Freshness, ReplaceOne, "RFC 9111 §5.3"),
    ("location", Application, ReplaceOne, "RFC 9110 §10.2.2"),
    ("retry-after", Application, ReplaceOne, "RFC 9110 §10.2.3"),
    ("age", Application, ReplaceOne, "RFC 9111 §5.1"),
    ("date", Application, ReplaceOne, "RFC 9110 §6.6.1"),
    ("server", Application, ReplaceOne, "RFC 9110 §10.2.4"),
    ("allow", Application, Append, "RFC 9110 §10.2.1"),
    ("vary", Application, Append, "RFC 9110 §12.5.5"),
    ("via", Application, Append, "RFC 9110 §7.6.3"),
    ("www-authenticate", Application, Append, "RFC 9110 §11.6.1"),
    (
        "proxy-authenticate",
        Application,
        Append,
        "RFC 9110 §11.7.1",
    ),
    ("set-cookie", Application, Append, "RFC 6265 §4.1"),
    ("link", Application, Append, "RFC 8288 §3"),
    (
        "strict-transport-security",
        Application,
        ReplaceOne,
        "RFC 6797 §6.1",
    ),
    ("x-frame-options", Application, ReplaceOne, "RFC 7034 §2"),
    (
        "x-content-type-options",
        Application,
        ReplaceOne,
        "Fetch, X-Content-Type-Options",
    ),
    (
        "access-control-allow-origin",
        Application,
        ReplaceOne,
        "Fetch, HTTP responses",
    ),
    (
        "access-control-allow-credentials",
        Application,
        ReplaceOne,
        "Fetch, HTTP responses",
    ),
    (
        "access-control-max-age",
        Application,
        ReplaceOne,
        "Fetch, HTTP responses",
    ),
    (
        "cross-origin-resource-policy",
        Application,
        ReplaceOne,
        "Fetch, Cross-Origin-Resource-Policy",
    ),
    (
        "cross-origin-opener-policy",
        Application,
        ReplaceOne,
        "HTML, cross-origin opener policies",
    ),
    (
        "cross-origin-embedder-policy",
        Application,
        ReplaceOne,
        "HTML, cross-origin embedder policies",
    ),
    (
        "referrer-policy",
        Application,
        ReplaceList,
        "Referrer Policy §4.1",
    ),
    (
        "content-security-policy",
        Application,
        Append,
        "CSP Level 3 §3.1",
    ),
    (
        "content-security-policy-report-only",
        Application,
        Append,
        "CSP Level 3 §3.2",
    ),
];

/// The names among `expected` whose [`field_rule`] differs from the rule
/// beside them, each with the rule that it got.
fn unlike(expected: &[(&'static str, FieldRule)]) -> Vec<String> {
    expected
        .iter()
        .filter_map(|&(name, rule)| {
            let got = field_rule(&HeaderName::from_static(name));
            (got != rule).then(|| format!("{name}: {got:?}, not {rule:?}"))
        })
        .collect()
}

/// [`PROTOCOL`], each name with [`FieldRule::Protocol`].
fn the_protocol_table() -> Vec<(&'static str, FieldRule)> {
    PROTOCOL
        .iter()
        .map(|&(name, _)| (name, FieldRule::Protocol))
        .collect()
}

/// [`CAPTURED`], each name with its rule.
fn the_captured_table() -> Vec<(&'static str, FieldRule)> {
    CAPTURED
        .iter()
        .map(|&(name, class, merge, _)| (name, FieldRule::Captured { class, merge }))
        .collect()
}

lets_expect! {
    expect(unlike(&expected)) as the_rules_of_header_fields {
        when the_fields_belong_to_the_transport_or_to_the_websocket_handshake {
            let expected = the_protocol_table();
            to are_protocol_fields { equal(Vec::<String>::new()) }
        }
        when the_fields_are_defined_to_join_a_response {
            let expected = the_captured_table();
            to have_the_class_and_the_merge_of_their_definitions { equal(Vec::<String>::new()) }
        }
        when the_names_begin_with_sec_websocket_and_no_row_names_them {
            let expected = vec![
                ("sec-websocket-x", FieldRule::Protocol),
                ("sec-websocket-key-2", FieldRule::Protocol),
            ];
            to are_protocol_fields { equal(Vec::<String>::new()) }
        }
        when the_names_begin_with_content_and_no_row_names_them {
            let expected = vec![
                ("content-x-unknown", FieldRule::Captured { class: Content, merge: ReplaceList }),
                ("content-md5", FieldRule::Captured { class: Content, merge: ReplaceList }),
                ("content-dpr", FieldRule::Captured { class: Content, merge: ReplaceList }),
            ];
            to are_content_fields_that_keep_each_value { equal(Vec::<String>::new()) }
        }
        when the_names_are_of_no_class {
            let expected = vec![
                ("x-application", FieldRule::Captured { class: Application, merge: Append }),
                ("x-content", FieldRule::Captured { class: Application, merge: Append }),
                ("contents", FieldRule::Captured { class: Application, merge: Append }),
                ("sec-fetch-site", FieldRule::Captured { class: Application, merge: Append }),
            ];
            to are_application_fields_that_follow_the_values_of_the_response { equal(Vec::<String>::new()) }
        }
    }
}

// Header field replacement is separate from the cardinality of either set.
// Every spec invokes the merge anew and compares the complete ordered field set.
// A leaf is named after its expected lines as a function of the two sets, and
// a name stands for the same function in each spec below.
fn reconcile_header(key: header::HeaderName, existing: &[&str], incoming: &[&str]) -> Vec<String> {
    let mut headers = header::HeaderMap::new();
    for value in existing {
        headers.append(key.clone(), header::HeaderValue::from_str(value).unwrap());
    }
    let mut parts = crate::ResponseParts::default();
    for value in incoming {
        parts.append_header(key.clone(), header::HeaderValue::from_str(value).unwrap());
    }
    merge(&mut headers, &parts.headers, |_, _| true);
    field_lines(&headers, key)
}

lets_expect! {
    expect(reconcile_header(key, existing, incoming)) as list_header_cardinality {
        let key = header::CACHE_CONTROL;
        let existing = &["private"];
        let incoming = &["no-store", "max-age=60"];
        to holds_only_the_values_set { equal(vec!["no-store".to_string(), "max-age=60".to_string()]) }
        when one_incoming_value {
            let incoming = &["no-store"];
            to holds_only_the_values_set { equal(vec!["no-store".to_string()]) }
        }
        when no_incoming_value {
            let incoming = &[];
            to keeps_the_values_of_the_response { equal(vec!["private".to_string()]) }
        }
        when no_existing_value {
            let existing = &[];
            to holds_only_the_values_set { equal(vec!["no-store".to_string(), "max-age=60".to_string()]) }
            when one_incoming_value {
                let incoming = &["no-store"];
                to holds_only_the_values_set { equal(vec!["no-store".to_string()]) }
            }
            when no_incoming_value {
                let incoming = &[];
                to holds_no_value { equal(Vec::<String>::new()) }
            }
        }
        when multiple_existing_values {
            let existing = &["private", "max-age=5"];
            to holds_only_the_values_set { equal(vec!["no-store".to_string(), "max-age=60".to_string()]) }
            when one_incoming_value {
                let incoming = &["no-store"];
                to holds_only_the_values_set { equal(vec!["no-store".to_string()]) }
            }
            when no_incoming_value {
                let incoming = &[];
                to keeps_the_values_of_the_response { equal(vec!["private".to_string(), "max-age=5".to_string()]) }
            }
        }
    }
}

lets_expect! {
    expect(reconcile_header(key, existing, incoming)) as singleton_header_cardinality {
        let key = header::CONTENT_TYPE;
        let existing = &["text/plain"];
        let incoming = &["application/json", "application/xml"];
        to holds_only_the_last_value_set { equal(vec!["application/xml".to_string()]) }
        when one_incoming_value {
            let incoming = &["application/json"];
            to holds_only_the_last_value_set { equal(vec!["application/json".to_string()]) }
        }
        when no_incoming_value {
            let incoming = &[];
            to keeps_the_values_of_the_response { equal(vec!["text/plain".to_string()]) }
        }
        when no_existing_value {
            let existing = &[];
            to holds_only_the_last_value_set { equal(vec!["application/xml".to_string()]) }
            when one_incoming_value {
                let incoming = &["application/json"];
                to holds_only_the_last_value_set { equal(vec!["application/json".to_string()]) }
            }
            when no_incoming_value {
                let incoming = &[];
                to holds_no_value { equal(Vec::<String>::new()) }
            }
        }
        when multiple_existing_values {
            let existing = &["text/plain", "text/html"];
            to holds_only_the_last_value_set { equal(vec!["application/xml".to_string()]) }
            when one_incoming_value {
                let incoming = &["application/json"];
                to holds_only_the_last_value_set { equal(vec!["application/json".to_string()]) }
            }
            when no_incoming_value {
                let incoming = &[];
                to keeps_the_values_of_the_response { equal(vec!["text/plain".to_string(), "text/html".to_string()]) }
            }
        }
    }
}

lets_expect! {
    expect(reconcile_header(key, existing, incoming)) as appended_header_cardinality {
        let key = header::SET_COOKIE;
        let existing = &["a=1"];
        let incoming = &["c=3", "d=4"];
        to holds_the_values_of_the_response_and_then_the_values_set { equal(vec!["a=1".to_string(), "c=3".to_string(), "d=4".to_string()]) }
        when one_incoming_value {
            let incoming = &["c=3"];
            to holds_the_values_of_the_response_and_then_the_values_set { equal(vec!["a=1".to_string(), "c=3".to_string()]) }
        }
        when no_incoming_value {
            let incoming = &[];
            to keeps_the_values_of_the_response { equal(vec!["a=1".to_string()]) }
        }
        when no_existing_value {
            let existing = &[];
            to holds_only_the_values_set { equal(vec!["c=3".to_string(), "d=4".to_string()]) }
            when one_incoming_value {
                let incoming = &["c=3"];
                to holds_only_the_values_set { equal(vec!["c=3".to_string()]) }
            }
            when no_incoming_value {
                let incoming = &[];
                to holds_no_value { equal(Vec::<String>::new()) }
            }
        }
        when multiple_existing_values {
            let existing = &["a=1", "b=2"];
            to holds_the_values_of_the_response_and_then_the_values_set { equal(vec!["a=1".to_string(), "b=2".to_string(), "c=3".to_string(), "d=4".to_string()]) }
            when one_incoming_value {
                let incoming = &["c=3"];
                to holds_the_values_of_the_response_and_then_the_values_set { equal(vec!["a=1".to_string(), "b=2".to_string(), "c=3".to_string()]) }
            }
            when no_incoming_value {
                let incoming = &[];
                to keeps_the_values_of_the_response { equal(vec!["a=1".to_string(), "b=2".to_string()]) }
            }
        }
    }
}

lets_expect! {
    expect(reconcile_header(key, existing, incoming)) as header_field_contract {
        let key = header::CACHE_CONTROL;
        let existing = &["private"];
        let incoming = &["no-store", "max-age=60"];
        to holds_only_the_values_set { equal(vec!["no-store".to_string(), "max-age=60".to_string()]) }
        when the_field_is_content_encoding {
            let key = header::CONTENT_ENCODING;
            let existing = &["br"];
            let incoming = &["gzip", "identity"];
            to holds_only_the_values_set { equal(vec!["gzip".to_string(), "identity".to_string()]) }
        }
        when the_field_is_accept_ranges {
            let key = header::ACCEPT_RANGES;
            let existing = &["none"];
            let incoming = &["bytes", "custom"];
            to holds_only_the_values_set { equal(vec!["bytes".to_string(), "custom".to_string()]) }
        }
        when the_field_is_content_type {
            let key = header::CONTENT_TYPE;
            let existing = &["text/plain"];
            let incoming = &["text/html", "application/json"];
            to holds_only_the_last_value_set { equal(vec!["application/json".to_string()]) }
        }
        when the_field_is_location {
            let key = header::LOCATION;
            let existing = &["/old"];
            let incoming = &["/one", "/two"];
            to holds_only_the_last_value_set { equal(vec!["/two".to_string()]) }
        }
        when the_field_is_etag {
            let key = header::ETAG;
            let existing = &["old"];
            let incoming = &["one", "two"];
            to holds_only_the_last_value_set { equal(vec!["two".to_string()]) }
        }
        when the_field_is_last_modified {
            let key = header::LAST_MODIFIED;
            let existing = &["Mon, 01 Jan 2024 00:00:00 GMT"];
            let incoming = &["Tue, 02 Jan 2024 00:00:00 GMT", "Wed, 03 Jan 2024 00:00:00 GMT"];
            to holds_only_the_last_value_set { equal(vec!["Wed, 03 Jan 2024 00:00:00 GMT".to_string()]) }
        }
        when the_field_is_expires {
            let key = header::EXPIRES;
            let existing = &["Mon, 01 Jan 2024 00:00:00 GMT"];
            let incoming = &["Tue, 02 Jan 2024 00:00:00 GMT", "Wed, 03 Jan 2024 00:00:00 GMT"];
            to holds_only_the_last_value_set { equal(vec!["Wed, 03 Jan 2024 00:00:00 GMT".to_string()]) }
        }
        when the_field_is_content_disposition {
            let key = header::CONTENT_DISPOSITION;
            let existing = &["inline"];
            let incoming = &["attachment; filename=one", "attachment; filename=two"];
            to holds_only_the_last_value_set { equal(vec!["attachment; filename=two".to_string()]) }
        }
        when the_field_is_content_range {
            let key = header::CONTENT_RANGE;
            let existing = &["bytes 0-1/5"];
            let incoming = &["bytes 1-2/5", "bytes 2-3/5"];
            to holds_only_the_last_value_set { equal(vec!["bytes 2-3/5".to_string()]) }
        }
        when the_field_is_content_location {
            let key = header::CONTENT_LOCATION;
            let existing = &["/framework"];
            let incoming = &["/one", "/two"];
            to holds_only_the_last_value_set { equal(vec!["/two".to_string()]) }
        }
        when the_field_is_retry_after {
            let key = header::RETRY_AFTER;
            let existing = &["1"];
            let incoming = &["2", "3"];
            to holds_only_the_last_value_set { equal(vec!["3".to_string()]) }
        }
        when the_field_is_strict_transport_security {
            let key = header::STRICT_TRANSPORT_SECURITY;
            let existing = &["max-age=1"];
            let incoming = &["max-age=2", "max-age=3"];
            to holds_only_the_last_value_set { equal(vec!["max-age=3".to_string()]) }
        }
        when the_field_is_content_digest {
            let key = header::HeaderName::from_static("content-digest");
            let existing = &["sha-256=:old:"];
            let incoming = &["sha-256=:one:", "sha-512=:two:"];
            to holds_only_the_values_set { equal(vec!["sha-256=:one:".to_string(), "sha-512=:two:".to_string()]) }
        }
        when the_field_is_repr_digest {
            let key = header::HeaderName::from_static("repr-digest");
            let existing = &["sha-256=:old:"];
            let incoming = &["sha-256=:one:", "sha-512=:two:"];
            to holds_only_the_values_set { equal(vec!["sha-256=:one:".to_string(), "sha-512=:two:".to_string()]) }
        }
        when the_field_is_digest {
            let key = header::HeaderName::from_static("digest");
            let existing = &["sha-256=old"];
            let incoming = &["sha-256=one", "sha-512=two"];
            to holds_only_the_values_set { equal(vec!["sha-256=one".to_string(), "sha-512=two".to_string()]) }
        }
        when the_field_is_referrer_policy {
            let key = header::REFERRER_POLICY;
            let existing = &["no-referrer"];
            let incoming = &["origin", "strict-origin"];
            to holds_only_the_values_set { equal(vec!["origin".to_string(), "strict-origin".to_string()]) }
        }
        when the_field_is_an_unknown_content_field {
            let key = header::HeaderName::from_static("content-x-unknown");
            let existing = &["old"];
            let incoming = &["one", "two"];
            to holds_only_the_values_set { equal(vec!["one".to_string(), "two".to_string()]) }
        }
        when the_field_is_a_content_security_policy {
            let key = header::CONTENT_SECURITY_POLICY;
            let existing = &["default-src 'self'"];
            let incoming = &["img-src *", "script-src 'none'"];
            to holds_the_values_of_the_response_and_then_the_values_set { equal(vec!["default-src 'self'".to_string(), "img-src *".to_string(), "script-src 'none'".to_string()]) }
        }
        when the_field_is_access_control_allow_origin {
            let key = header::ACCESS_CONTROL_ALLOW_ORIGIN;
            let existing = &["https://one.test"];
            let incoming = &["https://two.test", "https://three.test"];
            to holds_only_the_last_value_set { equal(vec!["https://three.test".to_string()]) }
        }
        when the_field_belongs_to_the_transport {
            let existing = &["framework"];
            let incoming = &["one", "two"];
            when it_is_connection {
                let key = header::CONNECTION;
                to keeps_the_values_of_the_response { equal(vec!["framework".to_string()]) }
            }
            when it_is_keep_alive {
                let key = header::HeaderName::from_static("keep-alive");
                to keeps_the_values_of_the_response { equal(vec!["framework".to_string()]) }
            }
            when it_is_proxy_connection {
                let key = header::HeaderName::from_static("proxy-connection");
                to keeps_the_values_of_the_response { equal(vec!["framework".to_string()]) }
            }
            when it_is_te {
                let key = header::TE;
                to keeps_the_values_of_the_response { equal(vec!["framework".to_string()]) }
            }
            when it_is_trailer {
                let key = header::TRAILER;
                to keeps_the_values_of_the_response { equal(vec!["framework".to_string()]) }
            }
            when it_is_transfer_encoding {
                let key = header::TRANSFER_ENCODING;
                to keeps_the_values_of_the_response { equal(vec!["framework".to_string()]) }
            }
            when it_is_upgrade {
                let key = header::UPGRADE;
                to keeps_the_values_of_the_response { equal(vec!["framework".to_string()]) }
            }
            when it_is_content_length {
                let key = header::CONTENT_LENGTH;
                to keeps_the_values_of_the_response { equal(vec!["framework".to_string()]) }
            }
            when it_is_a_websocket_field {
                let key = header::SEC_WEBSOCKET_VERSION;
                to keeps_the_values_of_the_response { equal(vec!["framework".to_string()]) }
            }
            when it_is_an_unknown_websocket_field {
                let key = header::HeaderName::from_static("sec-websocket-x");
                to keeps_the_values_of_the_response { equal(vec!["framework".to_string()]) }
            }
        }
        when the_field_is_set_cookie {
            let key = header::SET_COOKIE;
            let existing = &["a=1"];
            let incoming = &["b=2", "c=3"];
            to holds_the_values_of_the_response_and_then_the_values_set { equal(vec!["a=1".to_string(), "b=2".to_string(), "c=3".to_string()]) }
        }
        when the_field_is_vary {
            let key = header::VARY;
            let existing = &["Accept"];
            let incoming = &["Origin", "Accept-Encoding"];
            to holds_the_values_of_the_response_and_then_the_values_set { equal(vec!["Accept".to_string(), "Origin".to_string(), "Accept-Encoding".to_string()]) }
        }
        when the_field_is_custom {
            let key = header::HeaderName::from_static("x-custom");
            let existing = &["old"];
            let incoming = &["one", "two"];
            to holds_the_values_of_the_response_and_then_the_values_set { equal(vec!["old".to_string(), "one".to_string(), "two".to_string()]) }
        }
    }
}

/// `name: value`, as a line of [`merged_beside_another_field`].
fn line(name: &str, value: &str) -> (String, String) {
    (name.to_owned(), value.to_owned())
}

/// The lines of a response that carried `x-other: kept` and the values
/// `existing` of `key`, after the merge of the values `incoming` of `key`
/// that the application set, where `joins` is whether the response takes
/// that field: ordered by name, each name with its values in their order.
fn merged_beside_another_field(
    key: header::HeaderName,
    existing: &[&str],
    incoming: &[&str],
    joins: bool,
) -> Vec<(String, String)> {
    let mut headers = header::HeaderMap::new();
    headers.append(
        header::HeaderName::from_static("x-other"),
        header::HeaderValue::from_static("kept"),
    );
    for value in existing {
        headers.append(key.clone(), header::HeaderValue::from_str(value).unwrap());
    }
    let mut parts = crate::ResponseParts::default();
    for value in incoming {
        parts.append_header(key.clone(), header::HeaderValue::from_str(value).unwrap());
    }
    merge(&mut headers, &parts.headers, |_, _| joins);
    fields(&headers)
}

// A merge touches only the field that the application set: a field of
// another name on the response keeps its value under every rule. Where the
// field joins, the number of values on either side concerns only the field
// set, so it stays at one and two here; where it does not join, the values
// on the response vary, since they are what must stay. Several fields set at
// once are specified with `apply`.
lets_expect! {
    expect(merged_beside_another_field(key, existing, incoming, joins)) as the_merge_into_a_response_that_carries_another_field {
        let key = header::CACHE_CONTROL;
        let existing = &["private"];
        let incoming = &["no-store", "max-age=60"];
        let joins = true;
        when the_values_set_replace_those_of_the_response {
            to leaves_the_other_field_as_it_was {
                equal(vec![
                    line("cache-control", "no-store"),
                    line("cache-control", "max-age=60"),
                    line("x-other", "kept"),
                ])
            }
        }
        when the_last_value_set_replaces_those_of_the_response {
            let key = header::CONTENT_TYPE;
            let existing = &["text/plain"];
            let incoming = &["application/json", "application/xml"];
            to leaves_the_other_field_as_it_was {
                equal(vec![line("content-type", "application/xml"), line("x-other", "kept")])
            }
        }
        when the_values_set_follow_those_of_the_response {
            let key = header::SET_COOKIE;
            let existing = &["a=1"];
            let incoming = &["c=3", "d=4"];
            to leaves_the_other_field_as_it_was {
                equal(vec![
                    line("set-cookie", "a=1"),
                    line("set-cookie", "c=3"),
                    line("set-cookie", "d=4"),
                    line("x-other", "kept"),
                ])
            }
        }
        when the_field_set_belongs_to_the_transport {
            let key = header::CONNECTION;
            let existing = &["framework"];
            let incoming = &["one", "two"];
            to leaves_the_response_as_it_was {
                equal(vec![line("connection", "framework"), line("x-other", "kept")])
            }
            when the_response_carries_no_value_of_it {
                let existing = &[];
                to leaves_the_response_as_it_was { equal(vec![line("x-other", "kept")]) }
            }
            when the_response_carries_several_values_of_it {
                let existing = &["framework", "close"];
                to leaves_the_response_as_it_was {
                    equal(vec![
                        line("connection", "framework"),
                        line("connection", "close"),
                        line("x-other", "kept"),
                    ])
                }
            }
        }
        when the_response_takes_no_such_field {
            let joins = false;
            to leaves_the_response_as_it_was {
                equal(vec![line("cache-control", "private"), line("x-other", "kept")])
            }
            when the_response_carries_no_value_of_it {
                let existing = &[];
                to leaves_the_response_as_it_was { equal(vec![line("x-other", "kept")]) }
            }
            when the_response_carries_several_values_of_it {
                let existing = &["private", "no-cache"];
                to leaves_the_response_as_it_was {
                    equal(vec![
                        line("cache-control", "private"),
                        line("cache-control", "no-cache"),
                        line("x-other", "kept"),
                    ])
                }
            }
            when the_last_value_set_would_replace_those_of_the_response {
                let key = header::ETAG;
                let existing = &["file"];
                let incoming = &["one", "two"];
                to leaves_the_response_as_it_was {
                    equal(vec![line("etag", "file"), line("x-other", "kept")])
                }
                when the_response_carries_no_value_of_it {
                    let existing = &[];
                    to leaves_the_response_as_it_was { equal(vec![line("x-other", "kept")]) }
                }
                when the_response_carries_several_values_of_it {
                    let existing = &["file", "other"];
                    to leaves_the_response_as_it_was {
                        equal(vec![
                            line("etag", "file"),
                            line("etag", "other"),
                            line("x-other", "kept"),
                        ])
                    }
                }
            }
            when the_values_set_would_follow_those_of_the_response {
                let key = header::SET_COOKIE;
                let existing = &["a=1"];
                let incoming = &["c=3", "d=4"];
                to leaves_the_response_as_it_was {
                    equal(vec![line("set-cookie", "a=1"), line("x-other", "kept")])
                }
                when the_response_carries_no_value_of_it {
                    let existing = &[];
                    to leaves_the_response_as_it_was { equal(vec![line("x-other", "kept")]) }
                }
                when the_response_carries_several_values_of_it {
                    let existing = &["a=1", "b=2"];
                    to leaves_the_response_as_it_was {
                        equal(vec![
                            line("set-cookie", "a=1"),
                            line("set-cookie", "b=2"),
                            line("x-other", "kept"),
                        ])
                    }
                }
            }
        }
    }
}
