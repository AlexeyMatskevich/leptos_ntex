use super::*;
use lets_expect::*;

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

/// Response header fields that join a response, with the class and the
/// merge that the definition of each gives it: a field defined as a list
/// (`#rule`) keeps each of its values, a field defined as one value keeps
/// the last.
///
/// The section "Header fields" of the rustdoc of `ResponseOptions` gives
/// each of these names this class and this merge, by name, by the prefix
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
