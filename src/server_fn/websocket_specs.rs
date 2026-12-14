use super::*;
use crate::tests::support::ws as client;
use lets_expect::*;
use ntex::web::test::TestRequest;
use server_fn::error::ServerFnError;
use std::collections::BTreeSet;

fn protocol_request(fields: &[&[u8]]) -> HttpRequest {
    let mut request = TestRequest::default()
        .header(header::UPGRADE, "websocket")
        .header(header::CONNECTION, "upgrade")
        .header(header::SEC_WEBSOCKET_VERSION, "13")
        .header(header::SEC_WEBSOCKET_KEY, "dGhlIHNhbXBsZSBub25jZQ==");
    for field in fields {
        request = request.header(
            header::SEC_WEBSOCKET_PROTOCOL,
            header::HeaderValue::from_bytes(field).unwrap(),
        );
    }
    request.to_http_request()
}

/// The names `names` as the set that a request offers.
fn offered(names: &[&str]) -> Option<BTreeSet<String>> {
    Some(names.iter().map(|name| (*name).to_owned()).collect())
}

/// The token characters of RFC 9110.
const TOKEN_CHARACTERS: &str =
    "!#$%&'*+-.0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ^_`abcdefghijklmnopqrstuvwxyz|~";

/// The delimiters of RFC 9110 other than the comma.
const DELIMITERS: &str = "\"()/:;<=>?@[\\]{}";

/// The characters of a probe, each in the bucket of what
/// [`offered_subprotocols`] gives for one field line that holds the
/// character between a prefix and a suffix.
#[derive(Debug, PartialEq)]
struct NameCharacters {
    /// The list holds exactly one name, these characters.
    held: String,
    /// No list.
    refused: String,
    /// Any other list.
    otherwise: String,
}

/// The characters of `characters`, in their order, each between the prefix
/// and the suffix of `around`, sorted into the buckets of [`NameCharacters`].
fn name_characters(characters: &str, around: (&str, &str)) -> NameCharacters {
    let mut sorted = NameCharacters {
        held: String::new(),
        refused: String::new(),
        otherwise: String::new(),
    };
    for character in characters.chars() {
        let name = format!("{}{character}{}", around.0, around.1);
        let request = protocol_request(&[name.as_bytes()]);
        let bucket = match offered_subprotocols(&request) {
            Some(names) if names.len() == 1 && names.contains(name.as_str()) => &mut sorted.held,
            None => &mut sorted.refused,
            Some(_) => &mut sorted.otherwise,
        };
        bucket.push(character);
    }
    sorted
}

// The preparation of an upgrade reads the subprotocols that a handshake
// offers: each non-empty item of its Sec-WebSocket-Protocol fields without
// the whitespace around it and in its own case, no name without such fields,
// and no list when they do not hold a non-empty list of unique tokens.
lets_expect! {
    expect(offered_subprotocols(&protocol_request(fields)).map(|offered| offered.into_iter().map(str::to_owned).collect::<BTreeSet<_>>())) as offered_subprotocol_list {
        let fields: &[&[u8]] = &[b"chat"];
        to accepts_unique_protocols { equal(offered(&["chat"])) }
        when offers_are_absent {
            let fields: &[&[u8]] = &[];
            to accepts_without_a_subprotocol { equal(offered(&[])) }
        }
        when an_empty_item_precedes_the_protocol {
            let fields: &[&[u8]] = &[b",chat"];
            to ignores_empty_items { equal(offered(&["chat"])) }
        }
        when an_empty_item_follows_the_protocol {
            let fields: &[&[u8]] = &[b"chat,"];
            to ignores_empty_items { equal(offered(&["chat"])) }
        }
        when empty_items_separate_protocols {
            let fields: &[&[u8]] = &[b"chat, \t, superchat"];
            to ignores_empty_items { equal(offered(&["chat", "superchat"])) }
        }
        when whitespace_surrounds_the_protocols {
            let fields: &[&[u8]] = &[b" \t chat \t , \t superchat \t "];
            to ignores_the_whitespace_around_names { equal(offered(&["chat", "superchat"])) }
        }
        when only_empty_items_are_offered {
            let fields: &[&[u8]] = &[b", \t,"];
            to rejects_a_list_without_protocols { be_none }
        }
        when the_field_value_is_empty {
            let fields: &[&[u8]] = &[b""];
            to rejects_a_list_without_protocols { be_none }
        }
        when an_item_contains_whitespace {
            let fields: &[&[u8]] = &[b"chat, bad token"];
            to rejects_an_invalid_token { be_none }
        }
        when an_item_contains_non_ascii_whitespace {
            let fields: &[&[u8]] = &["chat, \u{a0}superchat".as_bytes()];
            to rejects_an_invalid_token { be_none }
        }
        when a_field_contains_opaque_bytes {
            let fields: &[&[u8]] = &[b"chat,\xff"];
            to rejects_an_invalid_field { be_none }
        }
        when a_protocol_is_repeated {
            let fields: &[&[u8]] = &[b"chat, chat"];
            to rejects_duplicate_protocols { be_none }
        }
        when protocol_names_differ_only_in_case {
            let fields: &[&[u8]] = &[b"chat, Chat"];
            to accepts_distinct_protocols { equal(offered(&["Chat", "chat"])) }
        }
        when fields_are_repeated {
            let fields: &[&[u8]] = &[b"chat", b"superchat"];
            to accepts_combined_protocols { equal(offered(&["chat", "superchat"])) }
            when an_empty_field_precedes_a_protocol {
                let fields: &[&[u8]] = &[b"", b"superchat"];
                to ignores_empty_items { equal(offered(&["superchat"])) }
            }
            when a_field_of_empty_items_precedes_a_protocol {
                let fields: &[&[u8]] = &[b", \t", b"superchat"];
                to ignores_empty_items { equal(offered(&["superchat"])) }
            }
            when every_field_holds_only_empty_items {
                let fields: &[&[u8]] = &[b", \t", b""];
                to rejects_a_list_without_protocols { be_none }
            }
            when an_unreadable_field_follows_a_protocol {
                let fields: &[&[u8]] = &[b"chat", b"\xffsuperchat"];
                to rejects_an_invalid_field { be_none }
            }
            when a_field_of_non_ascii_text_follows_a_protocol {
                let fields: &[&[u8]] = &[b"chat", "caf\u{e9}".as_bytes()];
                to rejects_an_invalid_field { be_none }
            }
            when a_protocol_is_repeated {
                let fields: &[&[u8]] = &[b"chat", b"superchat, chat"];
                to rejects_duplicate_protocols { be_none }
            }
            when protocol_names_differ_only_in_case {
                let fields: &[&[u8]] = &[b"chat", b"Chat"];
                to accepts_distinct_protocols { equal(offered(&["Chat", "chat"])) }
            }
            when an_invalid_field_follows_a_protocol {
                let fields: &[&[u8]] = &[b"chat", b"bad token"];
                to rejects_an_invalid_token { be_none }
            }
        }
    }
    expect(name_characters(characters, around)) as the_characters_of_an_offered_subprotocol_name {
        let characters = "\t !\"#$%&'()*+-./0123456789:;<=>?@ABCDEFGHIJKLMNOPQRSTUVWXYZ[\\]^_`abcdefghijklmnopqrstuvwxyz{|}~";
        let around = ("a", "b");
        to are_the_token_characters_of_http {
            equal(NameCharacters {
                held: TOKEN_CHARACTERS.to_owned(),
                refused: format!("\t {DELIMITERS}"),
                otherwise: String::new(),
            })
        }
        when the_character_begins_the_name {
            let characters = "!\"#$%&'()*+-./0123456789:;<=>?@ABCDEFGHIJKLMNOPQRSTUVWXYZ[\\]^_`abcdefghijklmnopqrstuvwxyz{|}~";
            let around = ("", "ab");
            to are_the_token_characters_of_http {
                equal(NameCharacters {
                    held: TOKEN_CHARACTERS.to_owned(),
                    refused: DELIMITERS.to_owned(),
                    otherwise: String::new(),
                })
            }
        }
        when the_character_ends_the_name {
            let characters = "!\"#$%&'()*+-./0123456789:;<=>?@ABCDEFGHIJKLMNOPQRSTUVWXYZ[\\]^_`abcdefghijklmnopqrstuvwxyz{|}~";
            let around = ("ab", "");
            to are_the_token_characters_of_http {
                equal(NameCharacters {
                    held: TOKEN_CHARACTERS.to_owned(),
                    refused: DELIMITERS.to_owned(),
                    otherwise: String::new(),
                })
            }
        }
        when the_character_is_the_whole_name {
            let characters = "!\"#$%&'()*+-./0123456789:;<=>?@ABCDEFGHIJKLMNOPQRSTUVWXYZ[\\]^_`abcdefghijklmnopqrstuvwxyz{|}~";
            let around = ("", "");
            to are_the_token_characters_of_http {
                equal(NameCharacters {
                    held: TOKEN_CHARACTERS.to_owned(),
                    refused: DELIMITERS.to_owned(),
                    otherwise: String::new(),
                })
            }
        }
    }
}

/// The four header lines of a handshake of version 13 added to `request`.
fn handshake(request: TestRequest) -> TestRequest {
    request
        .header(header::UPGRADE, "websocket")
        .header(header::CONNECTION, "upgrade")
        .header(header::SEC_WEBSOCKET_VERSION, "13")
        .header(header::SEC_WEBSOCKET_KEY, "dGhlIHNhbXBsZSBub25jZQ==")
}

/// A request of the test request builder of ntex that satisfies the
/// requirements before `requirement` and does not satisfy `requirement`.
/// The builder attaches no connection, so a request that satisfies the
/// others misses `ConnectionHandedOver`.
fn violating(requirement: Requirement) -> TestRequest {
    let request = TestRequest::default();
    match requirement {
        Requirement::Get => handshake(request.method(http::Method::POST)),
        Requirement::Http11 => handshake(request.version(http::Version::HTTP_10)),
        Requirement::UpgradeWebsocket => request
            .header(header::UPGRADE, "h2c")
            .header(header::CONNECTION, "upgrade"),
        Requirement::ConnectionUpgrade => request
            .header(header::UPGRADE, "websocket")
            .header(header::CONNECTION, "keep-alive"),
        Requirement::VersionPresent => request
            .header(header::UPGRADE, "websocket")
            .header(header::CONNECTION, "upgrade"),
        Requirement::VersionSupported => request
            .header(header::UPGRADE, "websocket")
            .header(header::CONNECTION, "upgrade")
            .header(header::SEC_WEBSOCKET_VERSION, "99"),
        Requirement::Key => request
            .header(header::UPGRADE, "websocket")
            .header(header::CONNECTION, "upgrade")
            .header(header::SEC_WEBSOCKET_VERSION, "13")
            .header(header::SEC_WEBSOCKET_KEY, "x"),
        Requirement::Subprotocols => {
            handshake(request).header(header::SEC_WEBSOCKET_PROTOCOL, "bad token")
        }
        Requirement::ConnectionHandedOver => handshake(request),
    }
}

/// The first requirement that a handshake of version 13 with the line
/// `upgrade` of `Upgrade` and the line `connection` of `Connection` misses.
/// The test request builder attaches no connection, so a handshake whose
/// lines name both tokens misses `ConnectionHandedOver`.
fn first_unmet_with(upgrade: &'static [u8], connection: &'static [u8]) -> Option<Requirement> {
    let request = TestRequest::default()
        .header(
            header::UPGRADE,
            header::HeaderValue::from_bytes(upgrade).unwrap(),
        )
        .header(
            header::CONNECTION,
            header::HeaderValue::from_bytes(connection).unwrap(),
        )
        .header(header::SEC_WEBSOCKET_VERSION, "13")
        .header(header::SEC_WEBSOCKET_KEY, "dGhlIHNhbXBsZSBub25jZQ==")
        .to_http_request();
    Requirement::first_unmet(&request)
}

lets_expect! {
    expect(first_unmet_with(upgrade, connection)) as the_first_requirement_that_a_handshake_misses_by_its_upgrade_and_connection {
        let upgrade = b"websocket".as_slice();
        let connection = b"upgrade".as_slice();

        to is_the_connection_that_the_builder_does_not_attach { equal(Some(Requirement::ConnectionHandedOver)) }
        when its_upgrade_has_a_character_outside_ascii {
            let upgrade = b"websocket\xc2\xa0".as_slice();
            to is_the_upgrade_to_websocket { equal(Some(Requirement::UpgradeWebsocket)) }
        }
        when its_upgrade_is_not_utf_8 {
            let upgrade = b"websocket\xff".as_slice();
            to is_the_upgrade_to_websocket { equal(Some(Requirement::UpgradeWebsocket)) }
        }
        when its_connection_has_a_character_outside_ascii {
            let connection = b"upgrade\xc2\xa0".as_slice();
            to is_the_connection_upgrade { equal(Some(Requirement::ConnectionUpgrade)) }
        }
        when its_connection_is_not_utf_8 {
            let connection = b"upgrade\xff".as_slice();
            to is_the_connection_upgrade { equal(Some(Requirement::ConnectionUpgrade)) }
        }
    }
}

/// What `try_into_websocket` of `violating(requirement)`, with
/// `ServerFnError` as the error types, leaves: the requirement in the
/// extensions of the request and the error it returns.
#[derive(Debug, PartialEq)]
struct RefusedUpgrade {
    marker: Option<Requirement>,
    error: Option<ServerFnError>,
}

fn refused_upgrade(requirement: Requirement) -> RefusedUpgrade {
    upgrade_refusal(violating(requirement))
}

/// What `try_into_websocket` of `request`, with `ServerFnError` as the
/// error types, leaves: the requirement in the extensions of the request
/// and the error it returns.
fn upgrade_refusal(request: TestRequest) -> RefusedUpgrade {
    let _scope = crate::RequestScope::new();
    let (request, payload, ()) = request.to_http_parts();
    let upgrade = <crate::NtexRequest as server_fn::request::Req<
        ServerFnError,
        ServerFnError,
        ServerFnError,
    >>::try_into_websocket(crate::NtexRequest::from((request.clone(), payload)));
    let error = futures::executor::block_on(upgrade).err();
    let marker = request.extensions().get::<Requirement>().copied();
    RefusedUpgrade { marker, error }
}

/// Each of `versions` with what `try_into_websocket` leaves for
/// [`HandshakeLines::VALID`] with that value in its `Sec-WebSocket-Version`
/// line.
fn upgrade_refusal_for_each(versions: Vec<&'static str>) -> Vec<(&'static str, RefusedUpgrade)> {
    versions
        .into_iter()
        .map(|version| {
            let lines = HandshakeLines {
                websocket_version: Some(version),
                ..HandshakeLines::VALID
            };
            (version, upgrade_refusal(lines.request()))
        })
        .collect()
}

/// The lines of a request of the test request builder of ntex that bear on
/// the requirements of a handshake. [`HandshakeLines::VALID`] satisfies
/// each requirement but `ConnectionHandedOver`, since the builder attaches
/// no connection.
#[derive(Clone)]
struct HandshakeLines {
    method: http::Method,
    version: http::Version,
    upgrade: &'static str,
    connection: &'static str,
    /// The `Sec-WebSocket-Version` line, when there is one.
    websocket_version: Option<&'static str>,
    key: &'static str,
    /// The `Sec-WebSocket-Protocol` line, when there is one.
    subprotocols: Option<&'static str>,
}

impl HandshakeLines {
    const VALID: Self = Self {
        method: http::Method::GET,
        version: http::Version::HTTP_11,
        upgrade: "websocket",
        connection: "upgrade",
        websocket_version: Some("13"),
        key: "dGhlIHNhbXBsZSBub25jZQ==",
        subprotocols: None,
    };

    fn request(&self) -> TestRequest {
        let mut request = TestRequest::default()
            .method(self.method.clone())
            .version(self.version)
            .header(header::UPGRADE, self.upgrade)
            .header(header::CONNECTION, self.connection)
            .header(header::SEC_WEBSOCKET_KEY, self.key);
        if let Some(version) = self.websocket_version {
            request = request.header(header::SEC_WEBSOCKET_VERSION, version);
        }
        if let Some(subprotocols) = self.subprotocols {
            request = request.header(header::SEC_WEBSOCKET_PROTOCOL, subprotocols);
        }
        request
    }
}

/// What `try_into_websocket` of a handshake that misses a requirement
/// leaves: the requirement, and the error with `reason`.
fn refused_for(requirement: Requirement, reason: &str) -> RefusedUpgrade {
    RefusedUpgrade {
        marker: Some(requirement),
        error: Some(ServerFnError::Request(reason.to_owned())),
    }
}

/// A refusal: its status, its reason phrase and its header lines, ordered
/// by name.
#[derive(Debug, PartialEq)]
struct Refusal {
    status: u16,
    reason: String,
    lines: Vec<(String, String)>,
}

/// The refusal of a handshake that misses `requirement`: the response of
/// its [`Refusal::Handshake`](crate::entry::Refusal::Handshake).
fn refusal_of(requirement: Requirement) -> Refusal {
    let request = TestRequest::default().to_http_request();
    let response = crate::entry::Refusal::Handshake(requirement).response(&request);
    refusal_in(&response)
}

/// The status, the reason phrase and the header lines of `response`.
fn refusal_in(response: &HttpResponse) -> Refusal {
    Refusal {
        status: response.status().as_u16(),
        reason: response.head().reason().to_owned(),
        lines: crate::tests::support::http::fields(response.headers()),
    }
}

/// A `400` refusal with `reason` and the header line
/// `cache-control: no-store` alone.
fn bad_request(reason: &str) -> Refusal {
    Refusal {
        status: 400,
        reason: reason.to_owned(),
        lines: vec![("cache-control".to_owned(), "no-store".to_owned())],
    }
}

/// What [`settle`] returns for a response `200` that carries an
/// [`Upgrade`], to a request that carries no connection, which the commit of
/// that upgrade cannot take, and the requirement that it leaves in the
/// extensions of that request.
fn settled_without_a_connection() -> (Refusal, Option<Requirement>) {
    let request = TestRequest::default().to_http_request();
    let (connection, _channels) =
        Connection::new::<ServerFnError>(&LeptosServerFnConfig::new(), None, ScopeStop::default());
    let response = HttpResponse::new(StatusCode::OK);
    response.extensions_mut().insert(Upgrade {
        protocol: None,
        connection,
    });
    let _scope = crate::RequestScope::new();
    let settled = settle(NtexServerResponse::from(response), &request).take();
    (
        refusal_in(&settled),
        request.extensions().get::<Requirement>().copied(),
    )
}

lets_expect! {
    expect(upgrade_refusal(lines.request())) as the_upgrade_of_a_handshake_that_misses_two_requirements {
        when they_are_the_get_method_and_http_1_1 {
            let lines = HandshakeLines { method: http::Method::POST, version: http::Version::HTTP_10, ..HandshakeLines::VALID };
            to leaves_the_get_method {
                equal(refused_for(Requirement::Get, "Method Not Allowed"))
            }
        }
        when they_are_http_1_1_and_an_upgrade_field_with_websocket {
            let lines = HandshakeLines { version: http::Version::HTTP_10, upgrade: "h2c", ..HandshakeLines::VALID };
            to leaves_http_1_1 {
                equal(refused_for(Requirement::Http11, "WebSocket requires HTTP/1.1"))
            }
        }
        when they_are_an_upgrade_field_with_websocket_and_a_connection_field_with_upgrade {
            let lines = HandshakeLines { upgrade: "h2c", connection: "keep-alive", ..HandshakeLines::VALID };
            to leaves_the_upgrade_field {
                equal(refused_for(Requirement::UpgradeWebsocket, "No WebSocket UPGRADE header found"))
            }
        }
        when they_are_a_connection_field_with_upgrade_and_a_version_field {
            let lines = HandshakeLines { connection: "keep-alive", websocket_version: None, ..HandshakeLines::VALID };
            to leaves_the_connection_field {
                equal(refused_for(Requirement::ConnectionUpgrade, "No CONNECTION upgrade"))
            }
        }
        when they_are_a_version_field_and_a_supported_version {
            let lines = HandshakeLines { websocket_version: None, ..HandshakeLines::VALID };
            to leaves_the_version_field {
                equal(refused_for(Requirement::VersionPresent, "Websocket version header is required"))
            }
        }
        when they_are_a_supported_version_and_the_key {
            let lines = HandshakeLines { websocket_version: Some("99"), key: "x", ..HandshakeLines::VALID };
            to leaves_the_supported_version {
                equal(refused_for(Requirement::VersionSupported, "Unsupported version"))
            }
        }
        when they_are_the_key_and_the_subprotocol_list {
            let lines = HandshakeLines { key: "x", subprotocols: Some("bad token"), ..HandshakeLines::VALID };
            to leaves_the_key {
                equal(refused_for(Requirement::Key, "Handshake error"))
            }
        }
        when they_are_the_subprotocol_list_and_a_connection_handed_over {
            let lines = HandshakeLines { subprotocols: Some("bad token"), ..HandshakeLines::VALID };
            to leaves_the_subprotocol_list {
                equal(refused_for(Requirement::Subprotocols, "Invalid Sec-WebSocket-Protocol"))
            }
        }
    }
    expect(upgrade_refusal_for_each(versions)) as the_upgrade_of_a_handshake_by_the_value_of_its_version_field {
        let versions = vec!["13"];
        to leaves_only_the_connection_that_the_test_request_lacks {
            equal(vec![(
                "13",
                refused_for(Requirement::ConnectionHandedOver, "Connection upgrade is not available"),
            )])
        }
        when the_value_names_a_draft_version_of_the_protocol {
            let versions = vec!["0", "7", "8"];
            to leaves_the_supported_version {
                equal(vec![
                    ("0", refused_for(Requirement::VersionSupported, "Unsupported version")),
                    ("7", refused_for(Requirement::VersionSupported, "Unsupported version")),
                    ("8", refused_for(Requirement::VersionSupported, "Unsupported version")),
                ])
            }
        }
        when the_value_names_a_reserved_or_unassigned_version {
            let versions = vec!["12", "14", "99"];
            to leaves_the_supported_version {
                equal(vec![
                    ("12", refused_for(Requirement::VersionSupported, "Unsupported version")),
                    ("14", refused_for(Requirement::VersionSupported, "Unsupported version")),
                    ("99", refused_for(Requirement::VersionSupported, "Unsupported version")),
                ])
            }
        }
        when the_value_holds_13_with_other_characters {
            let versions = vec!["013", "13, 8"];
            to leaves_the_supported_version {
                equal(vec![
                    ("013", refused_for(Requirement::VersionSupported, "Unsupported version")),
                    ("13, 8", refused_for(Requirement::VersionSupported, "Unsupported version")),
                ])
            }
        }
    }
    expect(refused_upgrade(requirement)) as the_upgrade_of_a_handshake_that_misses_a_requirement {
        when the_method_is_not_get {
            let requirement = Requirement::Get;
            to leaves_the_requirement_and_an_error_with_its_reason {
                equal(refused_for(Requirement::Get, "Method Not Allowed"))
            }
        }
        when the_request_is_not_http_1_1 {
            let requirement = Requirement::Http11;
            to leaves_the_requirement_and_an_error_with_its_reason {
                equal(refused_for(Requirement::Http11, "WebSocket requires HTTP/1.1"))
            }
        }
        when no_upgrade_field_lists_websocket {
            let requirement = Requirement::UpgradeWebsocket;
            to leaves_the_requirement_and_an_error_with_its_reason {
                equal(refused_for(Requirement::UpgradeWebsocket, "No WebSocket UPGRADE header found"))
            }
        }
        when no_connection_field_lists_upgrade {
            let requirement = Requirement::ConnectionUpgrade;
            to leaves_the_requirement_and_an_error_with_its_reason {
                equal(refused_for(Requirement::ConnectionUpgrade, "No CONNECTION upgrade"))
            }
        }
        when the_version_field_is_missing {
            let requirement = Requirement::VersionPresent;
            to leaves_the_requirement_and_an_error_with_its_reason {
                equal(refused_for(Requirement::VersionPresent, "Websocket version header is required"))
            }
        }
        when the_version_is_not_supported {
            let requirement = Requirement::VersionSupported;
            to leaves_the_requirement_and_an_error_with_its_reason {
                equal(refused_for(Requirement::VersionSupported, "Unsupported version"))
            }
        }
        when the_key_is_not_16_bytes_in_base64 {
            let requirement = Requirement::Key;
            to leaves_the_requirement_and_an_error_with_its_reason {
                equal(refused_for(Requirement::Key, "Handshake error"))
            }
        }
        when the_subprotocol_list_is_malformed {
            let requirement = Requirement::Subprotocols;
            to leaves_the_requirement_and_an_error_with_its_reason {
                equal(refused_for(Requirement::Subprotocols, "Invalid Sec-WebSocket-Protocol"))
            }
        }
        when the_request_has_no_connection {
            let requirement = Requirement::ConnectionHandedOver;
            to leaves_the_requirement_and_an_error_with_its_reason {
                equal(refused_for(Requirement::ConnectionHandedOver, "Connection upgrade is not available"))
            }
        }
    }
    expect(refusal_of(requirement)) as the_refusal_of_a_requirement {
        when the_requirement_is_the_get_method {
            let requirement = Requirement::Get;
            to answers_405_with_the_allowed_method {
                equal(Refusal {
                    status: 405,
                    reason: "Method Not Allowed".to_owned(),
                    lines: vec![
                        ("allow".to_owned(), "GET".to_owned()),
                        ("cache-control".to_owned(), "no-store".to_owned()),
                    ],
                })
            }
        }
        when the_requirement_is_http_1_1 {
            let requirement = Requirement::Http11;
            to answers_400_with_its_reason { equal(bad_request("WebSocket requires HTTP/1.1")) }
        }
        when the_requirement_is_an_upgrade_field_with_websocket {
            let requirement = Requirement::UpgradeWebsocket;
            to answers_400_with_its_reason { equal(bad_request("No WebSocket UPGRADE header found")) }
        }
        when the_requirement_is_a_connection_field_with_upgrade {
            let requirement = Requirement::ConnectionUpgrade;
            to answers_400_with_its_reason { equal(bad_request("No CONNECTION upgrade")) }
        }
        when the_requirement_is_a_version_field {
            let requirement = Requirement::VersionPresent;
            to answers_400_with_its_reason { equal(bad_request("Websocket version header is required")) }
        }
        when the_requirement_is_a_supported_version {
            let requirement = Requirement::VersionSupported;
            to answers_400_with_the_supported_version {
                equal(Refusal {
                    status: 400,
                    reason: "Unsupported version".to_owned(),
                    lines: vec![
                        ("cache-control".to_owned(), "no-store".to_owned()),
                        ("sec-websocket-version".to_owned(), "13".to_owned()),
                    ],
                })
            }
        }
        when the_requirement_is_the_key {
            let requirement = Requirement::Key;
            to answers_400_with_its_reason { equal(bad_request("Handshake error")) }
        }
        when the_requirement_is_the_subprotocol_list {
            let requirement = Requirement::Subprotocols;
            to answers_400_with_its_reason { equal(bad_request("Invalid Sec-WebSocket-Protocol")) }
        }
        when the_requirement_is_a_connection_handed_over {
            let requirement = Requirement::ConnectionHandedOver;
            to answers_400_with_its_reason { equal(bad_request("Connection upgrade is not available")) }
        }
    }

    expect(settled_without_a_connection()) as the_settlement_of_an_upgrade_whose_connection_is_not_carried {
        to is_the_refusal_of_a_connection_handed_over_and_records_it {
            equal((
                bad_request("Connection upgrade is not available"),
                Some(Requirement::ConnectionHandedOver),
            ))
        }
    }
}

#[derive(Debug)]
struct PayloadStorage {
    payload: Bytes,
    shares_transport_storage: bool,
}

fn owns_payload(expected: Vec<u8>) -> impl Fn(&PayloadStorage) -> AssertionResult {
    move |actual| {
        if actual.payload.as_ref() == expected && !actual.shares_transport_storage {
            Ok(())
        } else {
            Err(AssertionError::new(vec![format!(
                "expected intact payload {expected:?} without transport storage; got {actual:?}"
            )]))
        }
    }
}

/// The Close reason with `code` and `description`.
fn closing_reason(code: CloseCode, description: &str) -> CloseReason {
    CloseReason {
        code,
        description: Some(description.to_owned()),
    }
}

/// The messages that a connection with `limit` as `payload_limit` delivers
/// from the client frames `bytes`, through its codec and its assembly, or
/// the Close reason of the first frame that it refuses.
fn read_by_a_connection(limit: usize, bytes: &[u8]) -> Result<Vec<Bytes>, CloseReason> {
    let refusal = |error| close_reason(error, limit);
    let codec = connection_codec(limit);
    let mut assembly = Assembly::default();
    let mut input = NBytesMut::copy_from_slice(bytes);
    let mut messages = Vec::new();
    while let Some(frame) = codec.decode(&mut input).map_err(refusal)? {
        messages.extend(assembly.accept(frame).map_err(refusal)?);
    }
    Ok(messages)
}

fn complete_frame(text: bool, payload: &[u8]) -> Frame {
    let bytes = NBytes::copy_from_slice(payload);
    if text {
        Frame::Text(bytes)
    } else {
        Frame::Binary(bytes)
    }
}

fn message_storage(text: bool, payload_len: usize) -> PayloadStorage {
    let mut input = NBytesMut::with_capacity(256 * 1024);
    // Masked client frame; lengths here remain in the one-byte length domain.
    input.extend_from_slice(&[
        if text { 0x81 } else { 0x82 },
        0x80 | payload_len as u8,
        0,
        0,
        0,
        0,
    ]);
    input.extend_from_slice(&vec![b'x'; payload_len]);
    let allocation = input.as_ptr() as usize;
    let capacity = input.capacity();
    let codec = connection_codec(1024);
    let frame = codec.decode(&mut input).unwrap().unwrap();
    let payload = Assembly::default().accept(frame).unwrap().unwrap();
    let shares_transport_storage =
        (allocation..allocation + capacity).contains(&(payload.as_ptr() as usize));
    // Keep the input alive until after comparing addresses, so a copy cannot reuse it.
    drop(input);
    PayloadStorage {
        payload,
        shares_transport_storage,
    }
}

/// [`message_storage`] for a binary message of `payload_len` bytes of an
/// empty first fragment and a last fragment that carries the whole payload
/// in a buffer that stands for the read buffer of a transport.
fn fragmented_message_storage(payload_len: usize) -> PayloadStorage {
    let mut transport = NBytesMut::with_capacity(256 * 1024);
    transport.extend_from_slice(&vec![b'x'; payload_len]);
    let allocation = transport.as_ptr() as usize;
    let capacity = transport.capacity();
    let in_transport =
        |bytes: &[u8]| (allocation..allocation + capacity).contains(&(bytes.as_ptr() as usize));
    let carried = transport.split_to(payload_len);
    assert!(
        in_transport(&carried),
        "the stand cuts the last fragment out of the buffer of its transport"
    );
    let mut assembly = Assembly::default();
    assert!(
        matches!(
            assembly.accept(Frame::Continuation(Item::FirstBinary(NBytes::new()))),
            Ok(None)
        ),
        "the first fragment opens the message"
    );
    let payload = assembly
        .accept(Frame::Continuation(Item::Last(carried)))
        .unwrap()
        .unwrap();
    let shares_transport_storage = in_transport(&payload);
    // Keep the transport alive until after comparing addresses, so a copy cannot reuse it.
    drop(transport);
    PayloadStorage {
        payload,
        shares_transport_storage,
    }
}

lets_expect! {
    expect(fragmented_message_storage(payload_len)) as the_storage_of_a_message_whose_last_fragment_carries_its_payload {
        let payload_len = 32;
        to owns_the_payload_without_transport_storage { owns_payload(vec![b'x'; payload_len]) }
    }
    expect(message_storage(text, payload_len)) as complete_message_storage {
        let text = false;
        let payload_len = 24;
        to owns_the_payload_without_transport_storage { owns_payload(vec![b'x'; payload_len]) }
        when the_message_is_empty {
            let payload_len = 0;
            to owns_the_payload_without_transport_storage { owns_payload(Vec::new()) }
        }
        when the_payload_fits_inline {
            let payload_len = 23;
            to owns_the_payload_without_transport_storage { owns_payload(vec![b'x'; payload_len]) }
        }
        when the_payload_exceeds_the_inline_boundary {
            let payload_len = 32;
            to owns_the_payload_without_transport_storage { owns_payload(vec![b'x'; payload_len]) }
        }
        when the_message_is_text {
            let text = true;
            to owns_the_payload_without_transport_storage { owns_payload(vec![b'x'; payload_len]) }
            when the_message_is_empty {
                let payload_len = 0;
                to owns_the_payload_without_transport_storage { owns_payload(Vec::new()) }
            }
            when the_payload_fits_inline {
                let payload_len = 23;
                to owns_the_payload_without_transport_storage { owns_payload(vec![b'x'; payload_len]) }
            }
            when the_payload_exceeds_the_inline_boundary {
                let payload_len = 32;
                to owns_the_payload_without_transport_storage { owns_payload(vec![b'x'; payload_len]) }
            }
        }
    }
    expect(read_by_a_connection(limit, &client::client_frame(if text { 0x81 } else { 0x82 }, &payload))) as complete_message_validation {
        let text = false;
        let payload = vec![b'x'; 24];
        let limit = 24;
        to accepts_the_inclusive_limit { equal(Ok(vec![Bytes::from(payload)])) }
        when the_message_exceeds_the_limit {
            let limit = 23;
            to rejects_an_oversized_message { equal(Err(closing_reason(CloseCode::Size, "message exceeds limit of 23 bytes"))) }
        }
        when the_message_is_text {
            let text = true;
            to accepts_the_inclusive_limit { equal(Ok(vec![Bytes::from(payload)])) }
            when the_message_exceeds_the_limit {
                let limit = 23;
                to rejects_an_oversized_message { equal(Err(closing_reason(CloseCode::Size, "message exceeds limit of 23 bytes"))) }
            }
            when the_text_is_invalid {
                let payload = vec![0xff; 24];
                to rejects_invalid_text { equal(Err(closing_reason(CloseCode::Invalid, "text frame payload is not valid UTF-8"))) }
                when the_message_exceeds_the_limit {
                    let limit = 23;
                    to rejects_size_before_text { equal(Err(closing_reason(CloseCode::Size, "message exceeds limit of 23 bytes"))) }
                }
            }
        }
    }
}

/// The capacity of the buffer of each message that the assembly delivers
/// when a message, text when `text` is set, arrives as frames whose payloads
/// hold `sizes` bytes each: one complete frame for one size, a first
/// fragment, continuations and a last fragment for more. The capacity is
/// read through `Vec::from`.
fn retained_capacities(text: bool, sizes: &[usize]) -> Vec<usize> {
    let payload = |size: usize| NBytes::from(vec![b'x'; size]);
    let frames = match sizes {
        [] => panic!("the fixture is written for messages of one or more frames"),
        [size] => vec![complete_frame(text, &vec![b'x'; *size])],
        [first, middle @ .., last] => {
            let first = if text {
                Item::FirstText(payload(*first))
            } else {
                Item::FirstBinary(payload(*first))
            };
            let middle = middle.iter().map(|size| Item::Continue(payload(*size)));
            std::iter::once(first)
                .chain(middle)
                .chain(std::iter::once(Item::Last(payload(*last))))
                .map(Frame::Continuation)
                .collect()
        }
    };
    let mut assembly = Assembly::default();
    frames
        .into_iter()
        .filter_map(|frame| {
            assembly
                .accept(frame)
                .expect("the assembly accepts the frame")
        })
        .map(|message| Vec::<u8>::from(message).capacity())
        .collect()
}

lets_expect! {
    expect(retained_capacities(text, &sizes)) as retained_message_storage {
        let text = false;
        let sizes = vec![65];
        to keeps_a_buffer_of_its_length { equal(vec![65]) }
        when the_message_is_empty {
            let sizes = vec![0];
            to keeps_a_buffer_of_its_length { equal(vec![0]) }
        }
        when the_message_arrives_in_two_fragments {
            let sizes = vec![64, 1];
            to keeps_a_buffer_of_its_length { equal(vec![65]) }
            when the_fragments_are_equal {
                let sizes = vec![32, 32];
                to keeps_a_buffer_of_its_length { equal(vec![64]) }
            }
            when the_first_fragment_is_empty {
                let sizes = vec![0, 5];
                to keeps_a_buffer_of_its_length { equal(vec![5]) }
            }
            when the_message_is_empty {
                let sizes = vec![0, 0];
                to keeps_a_buffer_of_its_length { equal(vec![0]) }
            }
        }
        when the_message_arrives_in_three_fragments {
            let sizes = vec![64, 1, 1];
            to keeps_a_buffer_of_its_length { equal(vec![66]) }
        }
        when the_message_is_text {
            let text = true;
            to keeps_a_buffer_of_its_length { equal(vec![65]) }
            when the_message_arrives_in_two_fragments {
                let sizes = vec![64, 1];
                to keeps_a_buffer_of_its_length { equal(vec![65]) }
            }
            when the_message_arrives_in_three_fragments {
                let sizes = vec![64, 1, 1];
                to keeps_a_buffer_of_its_length { equal(vec![66]) }
            }
        }
    }
}

/// Pairs of split points `(i, j)`, `i <= j`, at which `text` sent as three
/// fragments — first `..i`, continuation `i..j`, last `j..` — is not
/// delivered whole by a connection with the length of `text` as
/// `payload_limit`.
fn rejected_splits(text: &str) -> Vec<(usize, usize)> {
    let bytes = text.as_bytes();
    let mut rejected = Vec::new();
    for i in 0..=bytes.len() {
        for j in i..=bytes.len() {
            let frames = [
                client::client_frame(0x01, &bytes[..i]),
                client::client_frame(0x00, &bytes[i..j]),
                client::client_frame(0x80, &bytes[j..]),
            ]
            .concat();
            if read_by_a_connection(bytes.len(), &frames) != Ok(vec![Bytes::copy_from_slice(bytes)])
            {
                rejected.push((i, j));
            }
        }
    }
    rejected
}

lets_expect! {
    expect(rejected_splits(text)) as a_text_message_split_into_three_fragments {
        // Scalars of one, two, three and four bytes: 11 bytes, 78 pairs of split points.
        let text = "a\u{e9}\u{20ac}\u{1f600}z";
        to is_delivered_whole_at_every_pair_of_split_points { equal(Vec::<(usize, usize)>::new()) }
    }
}

/// A `payload_limit` above the limit of 4 MiB that `ws::Codec::new` sets for
/// a message: 5 MiB.
const ABOVE_4_MIB: usize = 5 * 1024 * 1024;

/// The lengths of the messages that a connection with [`ABOVE_4_MIB`] as
/// `payload_limit` delivers from a binary message whose frames carry
/// `sizes` bytes each, a complete frame for one size and a first and a last
/// fragment for two, or the Close reason of its refusal.
fn delivered_above_4_mib(sizes: &[usize]) -> Result<Vec<usize>, CloseReason> {
    let frames: Vec<u8> = match sizes {
        [size] => client::client_frame(0x82, &vec![b'x'; *size]),
        [first, last] => [
            client::client_frame(0x02, &vec![b'x'; *first]),
            client::client_frame(0x80, &vec![b'y'; *last]),
        ]
        .concat(),
        _ => panic!("the fixture is written for messages of one or two frames"),
    };
    read_by_a_connection(ABOVE_4_MIB, &frames)
        .map(|messages| messages.iter().map(Bytes::len).collect())
}

lets_expect! {
    expect(delivered_above_4_mib(&sizes)) as a_message_under_a_limit_above_4_mib {
        let sizes = vec![4_194_305];
        to is_delivered_whole { equal(Ok(vec![4_194_305])) }
        when the_message_is_as_long_as_the_limit {
            let sizes = vec![5_242_880];
            to is_delivered_whole { equal(Ok(vec![5_242_880])) }
        }
        when the_message_is_one_byte_longer_than_the_limit {
            let sizes = vec![5_242_881];
            to is_refused_with_1009 { equal(Err(closing_reason(CloseCode::Size, "message exceeds limit of 5242880 bytes"))) }
        }
        when the_message_arrives_in_two_fragments {
            let sizes = vec![2_097_152, 2_097_153];
            to is_delivered_whole { equal(Ok(vec![4_194_305])) }
            when the_message_is_one_byte_longer_than_the_limit {
                let sizes = vec![2_621_440, 2_621_441];
                to is_refused_with_1009 { equal(Err(closing_reason(CloseCode::Size, "message exceeds limit of 5242880 bytes"))) }
            }
        }
    }
}

/// The head of a masked client frame with the first byte `first` and a
/// payload of `length` bytes, its length in its shortest form, followed by
/// the masking key and no payload.
fn a_masked_head(first: u8, length: u64) -> Vec<u8> {
    let length = match length {
        0..=125 => vec![0x80 | length as u8],
        126..=0xffff => [&[0x80 | 126][..], &(length as u16).to_be_bytes()].concat(),
        _ => [&[0x80 | 127][..], &length.to_be_bytes()].concat(),
    };
    [&[first][..], &length, &[0; 4]].concat()
}

/// `outcome` of each cell of the product of `limits`, `firsts` and
/// `lengths`, next to the cell.
fn cells<T>(
    limits: &[usize],
    firsts: &[u8],
    lengths: &[u64],
    outcome: impl Fn(usize, u8, u64) -> T,
) -> Vec<((usize, u8, u64), T)> {
    let mut cells = Vec::new();
    for &limit in limits {
        for &first in firsts {
            for &length in lengths {
                cells.push(((limit, first, length), outcome(limit, first, length)));
            }
        }
    }
    cells
}

/// For each cell of `limits`, `firsts` and `lengths`, the Close reason with
/// which the codec of a connection with that limit as `payload_limit`
/// refuses [`a_masked_head`] with that first byte and that length, or `None`
/// when it does not refuse it.
fn refusals_of_heads(
    limits: &[usize],
    firsts: &[u8],
    lengths: &[u64],
) -> Vec<((usize, u8, u64), Option<CloseReason>)> {
    cells(limits, firsts, lengths, |limit, first, length| {
        let mut input = NBytesMut::copy_from_slice(a_masked_head(first, length));
        connection_codec(limit)
            .decode(&mut input)
            .err()
            .map(|error| close_reason(error, limit))
    })
}

/// The refusal of a frame as an invalid control frame, in any cell.
fn as_an_invalid_control_frame(_: usize, _: u8, _: u64) -> Option<CloseReason> {
    Some(closing_reason(CloseCode::Protocol, "invalid control frame"))
}

/// The refusal of a frame as longer than `limit`, in a cell with `limit`.
fn as_longer_than_the_limit(limit: usize, _: u8, _: u64) -> Option<CloseReason> {
    Some(closing_reason(
        CloseCode::Size,
        &format!("message exceeds limit of {limit} bytes"),
    ))
}

lets_expect! {
    expect(refusals_of_heads(&limits, &firsts, &lengths)) as the_refusal_of_a_frame_by_the_length_in_its_head {
        let limits = vec![16, 125, 256, ABOVE_4_MIB];
        // Close, Ping and Pong.
        let firsts = vec![0x88, 0x89, 0x8a];
        // The first two in 16 bits, the others in 64 bits.
        let lengths = vec![126, 65_535, 65_536, 70_000, 4_294_967_296, 0x7fff_ffff_ffff_ffff];
        to refuses_a_control_frame_as_invalid_under_every_limit { equal(cells(&limits, &firsts, &lengths, as_an_invalid_control_frame)) }
        when the_frame_is_a_data_frame {
            // Text, binary and continuation, final and first fragments.
            let firsts = vec![0x81, 0x82, 0x80, 0x01, 0x02];
            let lengths = vec![4_294_967_296];
            to refuses_it_as_longer_than_the_limit { equal(cells(&limits, &firsts, &lengths, as_longer_than_the_limit)) }
        }
    }
}

/// What `Assembly::accept` did with one frame.
#[derive(Debug, PartialEq)]
enum Accepted {
    /// It returned `Ok(None)`.
    Kept,
    /// It returned `Ok(Some(message))`, with the bytes of the message.
    Delivered(Vec<u8>),
    /// It returned `Err`, with the Close reason of the refusal.
    Refused(CloseReason),
}

/// The refusal of a frame that interrupts a fragmented message.
fn interrupting() -> Accepted {
    Accepted::Refused(closing_reason(
        CloseCode::Protocol,
        "data frame interrupts a fragmented message",
    ))
}

/// The refusal of a fragment while no fragmented message is open.
fn unstarted() -> Accepted {
    Accepted::Refused(closing_reason(CloseCode::Protocol, "fragment not started"))
}

/// What one assembly does with each frame of `frames`, in order, up to and
/// including the first frame that it refuses.
fn accepted(frames: Vec<Frame>) -> Vec<Accepted> {
    let mut assembly = Assembly::default();
    let mut outcomes = Vec::new();
    for frame in frames {
        let outcome = match assembly.accept(frame) {
            Ok(None) => Accepted::Kept,
            Ok(Some(message)) => Accepted::Delivered(message.to_vec()),
            // The assembly refuses no frame for its size, so the limit is
            // not read.
            Err(error) => Accepted::Refused(close_reason(error, 0)),
        };
        let refused = matches!(outcome, Accepted::Refused(_));
        outcomes.push(outcome);
        if refused {
            break;
        }
    }
    outcomes
}

fn followed_by(mut before: Vec<Frame>, next: Frame) -> Vec<Frame> {
    before.push(next);
    before
}
fn text_frame(payload: &[u8]) -> Frame {
    Frame::Text(NBytes::copy_from_slice(payload))
}
fn binary_frame(payload: &[u8]) -> Frame {
    Frame::Binary(NBytes::copy_from_slice(payload))
}
fn first_text(payload: &[u8]) -> Frame {
    Frame::Continuation(Item::FirstText(NBytes::copy_from_slice(payload)))
}
fn first_binary(payload: &[u8]) -> Frame {
    Frame::Continuation(Item::FirstBinary(NBytes::copy_from_slice(payload)))
}
fn continuation(payload: &[u8]) -> Frame {
    Frame::Continuation(Item::Continue(NBytes::copy_from_slice(payload)))
}
fn last_fragment(payload: &[u8]) -> Frame {
    Frame::Continuation(Item::Last(NBytes::copy_from_slice(payload)))
}
fn ping_frame() -> Frame {
    Frame::Ping(NBytes::from_static(b"p"))
}
fn pong_frame() -> Frame {
    Frame::Pong(NBytes::from_static(b"p"))
}
fn close_frame() -> Frame {
    Frame::Close(None)
}

lets_expect! {
    expect(accepted(frames)) as message_assembly {
        let before = Vec::<Frame>::new();
        let next = binary_frame(b"ab");
        let frames = followed_by(before, next);
        to delivers_the_frame { equal(vec![Accepted::Delivered(b"ab".to_vec())]) }
        when the_frame_is_text {
            let next = text_frame(b"ab");
            to delivers_the_frame { equal(vec![Accepted::Delivered(b"ab".to_vec())]) }
        }
        when the_frame_opens_a_fragmented_message {
            let next = first_binary(b"ab");
            to keeps_the_fragment { equal(vec![Accepted::Kept]) }
        }
        when the_frame_opens_a_fragmented_text_message {
            let next = first_text(b"ab");
            to keeps_the_fragment { equal(vec![Accepted::Kept]) }
        }
        when the_frame_continues_a_message_that_is_not_open {
            let next = continuation(b"ab");
            to refuses_it_as_a_protocol_violation { equal(vec![unstarted()]) }
        }
        when the_frame_ends_a_message_that_is_not_open {
            let next = last_fragment(b"ab");
            to refuses_it_as_a_protocol_violation { equal(vec![unstarted()]) }
        }
        when the_frame_is_a_ping {
            let next = ping_frame();
            to delivers_nothing { equal(vec![Accepted::Kept]) }
        }
        when the_frame_is_a_pong {
            let next = pong_frame();
            to delivers_nothing { equal(vec![Accepted::Kept]) }
        }
        when the_frame_is_a_close {
            let next = close_frame();
            to delivers_nothing { equal(vec![Accepted::Kept]) }
        }
        when a_fragmented_message_is_open {
            let before = vec![first_binary(b"ab")];
            let next = continuation(b"cd");
            to keeps_the_continuation { equal(vec![Accepted::Kept, Accepted::Kept]) }
            when the_frame_ends_the_message {
                let next = last_fragment(b"cd");
                to delivers_the_message { equal(vec![Accepted::Kept, Accepted::Delivered(b"abcd".to_vec())]) }
            }
            when a_complete_data_frame_interrupts_the_message {
                let next = binary_frame(b"cd");
                to refuses_it_as_a_protocol_violation { equal(vec![Accepted::Kept, interrupting()]) }
                when the_frame_is_text {
                    let next = text_frame(b"cd");
                    to refuses_it_as_a_protocol_violation { equal(vec![Accepted::Kept, interrupting()]) }
                }
            }
            when another_fragmented_message_opens_inside_it {
                let next = first_binary(b"cd");
                to refuses_it_as_a_protocol_violation { equal(vec![Accepted::Kept, interrupting()]) }
                when the_other_message_is_text {
                    let next = first_text(b"cd");
                    to refuses_it_as_a_protocol_violation { equal(vec![Accepted::Kept, interrupting()]) }
                }
            }
            when a_ping_arrives_between_its_fragments {
                let before = vec![first_binary(b"ab"), ping_frame()];
                let next = last_fragment(b"cd");
                to delivers_the_message { equal(vec![Accepted::Kept, Accepted::Kept, Accepted::Delivered(b"abcd".to_vec())]) }
            }
            when a_pong_arrives_between_its_fragments {
                let before = vec![first_binary(b"ab"), pong_frame()];
                let next = last_fragment(b"cd");
                to delivers_the_message { equal(vec![Accepted::Kept, Accepted::Kept, Accepted::Delivered(b"abcd".to_vec())]) }
            }
            when a_close_arrives_between_its_fragments {
                let before = vec![first_binary(b"ab"), close_frame()];
                let next = last_fragment(b"cd");
                to delivers_the_message { equal(vec![Accepted::Kept, Accepted::Kept, Accepted::Delivered(b"abcd".to_vec())]) }
            }
            when the_message_is_text {
                let before = vec![first_text(b"ab")];
                to keeps_the_continuation { equal(vec![Accepted::Kept, Accepted::Kept]) }
                when the_frame_ends_the_message {
                    let next = last_fragment(b"cd");
                    to delivers_the_message { equal(vec![Accepted::Kept, Accepted::Delivered(b"abcd".to_vec())]) }
                }
                when a_complete_data_frame_interrupts_the_message {
                    let next = binary_frame(b"cd");
                    to refuses_it_as_a_protocol_violation { equal(vec![Accepted::Kept, interrupting()]) }
                    when the_frame_is_text {
                        let next = text_frame(b"cd");
                        to refuses_it_as_a_protocol_violation { equal(vec![Accepted::Kept, interrupting()]) }
                    }
                }
                when another_fragmented_message_opens_inside_it {
                    let next = first_binary(b"cd");
                    to refuses_it_as_a_protocol_violation { equal(vec![Accepted::Kept, interrupting()]) }
                    when the_other_message_is_text {
                        let next = first_text(b"cd");
                        to refuses_it_as_a_protocol_violation { equal(vec![Accepted::Kept, interrupting()]) }
                    }
                }
            }
            when a_continuation_was_kept {
                let before = vec![first_binary(b"ab"), continuation(b"c")];
                let next = last_fragment(b"d");
                to delivers_the_message { equal(vec![Accepted::Kept, Accepted::Kept, Accepted::Delivered(b"abcd".to_vec())]) }
                when a_complete_data_frame_interrupts_the_message {
                    let next = binary_frame(b"d");
                    to refuses_it_as_a_protocol_violation { equal(vec![Accepted::Kept, Accepted::Kept, interrupting()]) }
                }
                when another_fragmented_message_opens_inside_it {
                    let next = first_binary(b"d");
                    to refuses_it_as_a_protocol_violation { equal(vec![Accepted::Kept, Accepted::Kept, interrupting()]) }
                }
            }
        }
        when a_fragmented_message_was_delivered {
            let before = vec![first_binary(b"ab"), last_fragment(b"cd")];
            let next = binary_frame(b"ef");
            to delivers_the_frame { equal(vec![Accepted::Kept, Accepted::Delivered(b"abcd".to_vec()), Accepted::Delivered(b"ef".to_vec())]) }
            when the_frame_opens_a_fragmented_message {
                let next = first_binary(b"ef");
                to keeps_the_fragment { equal(vec![Accepted::Kept, Accepted::Delivered(b"abcd".to_vec()), Accepted::Kept]) }
            }
            when the_frame_continues_a_message_that_is_not_open {
                let next = continuation(b"ef");
                to refuses_it_as_a_protocol_violation { equal(vec![Accepted::Kept, Accepted::Delivered(b"abcd".to_vec()), unstarted()]) }
            }
            when the_frame_ends_a_message_that_is_not_open {
                let next = last_fragment(b"ef");
                to refuses_it_as_a_protocol_violation { equal(vec![Accepted::Kept, Accepted::Delivered(b"abcd".to_vec()), unstarted()]) }
            }
        }
    }
}

struct RecordingCodec {
    inner: ConnectionCodec,
    capacities: std::cell::RefCell<Vec<usize>>,
}

impl Decoder for RecordingCodec {
    type Item = Frame;
    type Error = ProtocolError;

    fn decode(&self, input: &mut NBytesMut) -> Result<Option<Frame>, ProtocolError> {
        let capacity = input.capacity();
        let frame = self.inner.decode(input)?;
        if frame.is_some() {
            self.capacities.borrow_mut().push(capacity);
        }
        Ok(frame)
    }
}

#[derive(Debug)]
struct IncomingStorage {
    payloads: Vec<Bytes>,
    shares_transport_storage: bool,
}

async fn incoming_storage(text: bool) -> IncomingStorage {
    use ntex::{
        codec::Encoder,
        io::{Io, testing::IoTest},
    };
    let (client, server) = IoTest::create();
    let io = Io::new(server, ntex::SharedCfg::default()).boxed();
    let codec = RecordingCodec {
        inner: connection_codec(256 * 1024),
        capacities: Default::default(),
    };
    let outgoing = ws::Codec::new().set_client_mode();
    let small_message = || {
        if text {
            Message::Text("x".repeat(24).into())
        } else {
            Message::Binary(NBytes::from(vec![b'x'; 24]))
        }
    };
    let mut frames = ntex::util::BytePages::default();
    outgoing
        .encode(
            Message::Binary(NBytes::from(vec![b'L'; 128 * 1024])),
            &mut frames,
        )
        .unwrap();
    outgoing.encode(small_message(), &mut frames).unwrap();
    client.write(frames.freeze());
    let receive = || {
        crate::tests::support::runtime::within(
            "the next frame of the client",
            poll_fn(|cx| io.poll_recv(&codec, cx)),
        )
    };
    let large = receive().await.expect("large message decodes");
    assert!(matches!(&large, Frame::Binary(bytes) if bytes.len() == 128 * 1024));
    assert!(codec.capacities.borrow()[0] >= 128 * 1024);
    drop(large);
    let mut assembly = Assembly::default();
    let mut payloads = Vec::new();
    let mut transport_leases = Vec::new();
    let mut shares_transport_storage = false;
    for index in 0..4 {
        if index > 0 {
            let mut frame = ntex::util::BytePages::default();
            outgoing.encode(small_message(), &mut frame).unwrap();
            client.write(frame.freeze());
        }
        let frame = receive().await.expect("small message decodes");
        let lease = match &frame {
            Frame::Binary(bytes) | Frame::Text(bytes) => bytes.clone(),
            frame => panic!("expected a data frame, got {frame:?}"),
        };
        let payload = assembly.accept(frame).unwrap().unwrap();
        shares_transport_storage |= payload.as_ptr() == lease.as_ptr();
        // Live leases prevent allocator address reuse from looking like shared ownership.
        transport_leases.push(lease);
        payloads.push(payload);
    }
    io.terminate();
    IncomingStorage {
        payloads,
        shares_transport_storage,
    }
}

fn owns_incoming_payloads(actual: &IncomingStorage) -> AssertionResult {
    let expected = vec![Bytes::from(vec![b'x'; 24]); 4];
    if actual.payloads == expected && !actual.shares_transport_storage {
        Ok(())
    } else {
        Err(AssertionError::new(vec![format!(
            "expected four intact 24-byte payloads without transport storage; got {actual:?}"
        )]))
    }
}

lets_expect! {
    expect(crate::tests::support::runtime::run(move || incoming_storage(text))) as incoming_message_storage {
        let text = false;
        to releases_transport_storage_for_retained_payloads { owns_incoming_payloads }
        when the_message_is_text {
            let text = true;
            to releases_transport_storage_for_retained_payloads { owns_incoming_payloads }
        }
    }
}

/// How a response that holds a value in its extensions is held.
#[derive(Clone, Copy, Debug)]
enum Held {
    /// The response is dropped.
    Dropped,
    /// The response is dropped inside an `NtexServerResponse`.
    DroppedInsideAServerResponse,
    /// The response lives.
    Alive,
}

/// Whether a value in the extensions of a response, held as `held`, has
/// been dropped.
fn the_extension_dropped(held: Held) -> bool {
    struct Flag(Arc<std::sync::atomic::AtomicBool>);
    impl Drop for Flag {
        fn drop(&mut self) {
            self.0.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }
    let dropped = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let response = HttpResponse::Ok().build();
    response.extensions_mut().insert(Flag(Arc::clone(&dropped)));
    let alive = match held {
        Held::Dropped => {
            drop(response);
            None
        }
        Held::DroppedInsideAServerResponse => {
            let scope = crate::RequestScope::new();
            drop(NtexServerResponse::from(response));
            drop(scope);
            None
        }
        Held::Alive => Some(response),
    };
    let seen = dropped.load(std::sync::atomic::Ordering::SeqCst);
    drop(alive);
    seen
}

lets_expect! {
    expect(the_extension_dropped(held)) as a_value_in_the_extensions_of_a_response {
        let held = Held::Dropped;
        to is_dropped_with_the_response { be_true }
        when the_response_is_inside_a_server_response {
            let held = Held::DroppedInsideAServerResponse;
            to is_dropped_with_the_response { be_true }
        }
        when the_response_lives {
            let held = Held::Alive;
            to lives_with_it { be_false }
        }
    }
}

/// The handshake that [`Upgrade::prepare`] gets.
#[derive(Clone, Copy, Debug)]
enum Offered {
    /// A handshake that satisfies the requirements, on a connection that
    /// ntex flagged as an upgrade.
    Satisfying,
    /// The same handshake without its `Sec-WebSocket-Key` field.
    WithoutItsKey,
}

/// What becomes of the upgrade that [`Upgrade::prepare`] returns.
#[derive(Clone, Copy, Debug)]
enum Afterwards {
    /// The upgrade lives.
    Kept,
    /// The upgrade is dropped.
    Dropped,
}

/// The [`ConnectionScope`] of a dispatch after [`Upgrade::prepare`] ran for
/// its handshake.
#[derive(Debug, PartialEq)]
struct ScopeAfterPrepare {
    /// Whether the scope still holds its sender.
    holds_its_sender: bool,
    /// Whether `cancelled` of the scope is ready.
    cancelled: bool,
}

/// The scope of a handler, served over a memory transport, that runs
/// [`Upgrade::prepare`] for `offered` with a [`ConnectionScope`] in its
/// context and then treats the upgrade as `afterwards` says.
fn the_scope_after_prepare(offered: Offered, afterwards: Afterwards) -> ScopeAfterPrepare {
    use crate::tests::support::{
        runtime,
        wire::{self, Framing, MemoryPeer, Version},
        ws,
    };
    runtime::run(move || async move {
        let (observed, observation) = oneshot::channel();
        let observed = Arc::new(Mutex::new(Some(observed)));
        let handler = move |request: HttpRequest| {
            let observed = Arc::clone(&observed);
            async move {
                let owner = leptos::reactive::owner::Owner::new();
                let seen = owner.with(|| {
                    let scope = ConnectionScope::new();
                    leptos::context::provide_context(scope.clone());
                    let mut upgrade = Upgrade::prepare::<ServerFnError>(&request).ok();
                    if matches!(afterwards, Afterwards::Dropped) {
                        drop(upgrade.take());
                    }
                    let seen = ScopeAfterPrepare {
                        holds_its_sender: scope.holds_its_sender(),
                        cancelled: scope.clone().cancelled().now_or_never().is_some(),
                    };
                    drop(upgrade);
                    seen
                });
                if let Some(observed) = observed.lock().or_poisoned().take() {
                    let _ = observed.send(seen);
                }
                HttpResponse::Ok().build()
            }
        };
        let peer =
            MemoryPeer::serve(ntex::web::App::new().route("/", ntex::web::get().to(handler))).await;
        let mut call = ws::handshake("/");
        if matches!(offered, Offered::WithoutItsKey) {
            call.headers.retain(|(name, _)| name != "sec-websocket-key");
        }
        peer.send(&wire::request(
            &call,
            Version::Http11,
            Framing::ContentLength,
        ));
        let seen = runtime::within("the observation of the scope", observation)
            .await
            .expect("the handler observes the scope");
        drop(peer);
        seen
    })
}

lets_expect! {
    expect(the_scope_after_prepare(offered, afterwards)) as the_cancellation_scope_of_a_handshake {
        let offered = Offered::Satisfying;
        let afterwards = Afterwards::Kept;
        to gives_its_sender_to_the_upgrade_and_stays_uncancelled {
            equal(ScopeAfterPrepare { holds_its_sender: false, cancelled: false })
        }
        when the_upgrade_is_dropped {
            let afterwards = Afterwards::Dropped;
            to is_cancelled { equal(ScopeAfterPrepare { holds_its_sender: false, cancelled: true }) }
        }
        // A handshake that misses a requirement gets no upgrade, so what
        // becomes of the upgrade does not vary under it. A dispatch without a
        // scope in its context has no sender to give.
        when the_handshake_misses_a_requirement {
            let offered = Offered::WithoutItsKey;
            to keeps_its_sender_and_stays_uncancelled {
                equal(ScopeAfterPrepare { holds_its_sender: true, cancelled: false })
            }
        }
    }
}

/// What one step of a dispatch does with its [`ConnectionScope`].
#[derive(Clone, Copy, Debug)]
enum Step {
    /// A task waits for the cancellation, as a task of `Server::spawn` does;
    /// its wait is not polled yet.
    Wait,
    /// Each task whose wait is not over is polled once, as its executor
    /// polls it.
    Poll,
    /// An upgrade takes the sender, as [`Upgrade::prepare`] does.
    Take,
    /// Each sender taken so far is dropped, as with its upgrade.
    DropTaken,
    /// Every holder of the scope but the waiting tasks lets it go.
    ReleaseTheScope,
}

/// What one waiting task saw of its wait.
#[derive(Debug, PartialEq)]
struct Waited {
    /// How many polls of [`Step::Poll`] found the wait not over.
    pending: usize,
    /// How many wakes the waker of the task got by the last step.
    wakes: usize,
    /// Whether the wait is over after the last step.
    over: bool,
}

/// The [`ConnectionScope`] of a dispatch after its steps.
#[derive(Debug, PartialEq)]
struct ScopeAfterSteps {
    /// Whether the scope built its channel, read after every other read;
    /// `None` once only the waiting tasks hold the scope.
    built: Option<bool>,
    /// Whether no upgrade took the sender; `None` as for `built`.
    holds_its_sender: Option<bool>,
    /// Whether each take, in order, got a sender.
    taken: Vec<bool>,
    /// What each waiting task, in the order of its wait, saw.
    waits: Vec<Waited>,
}

/// A waker that counts its wakes.
#[derive(Default)]
struct Wakes(std::sync::atomic::AtomicUsize);

impl std::task::Wake for Wakes {
    fn wake(self: Arc<Self>) {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
}

/// The wait of one task, polled with the waker of that task.
struct Waiting {
    /// The wait, until a poll finds it over.
    wait: Option<BoxFuture<'static, ()>>,
    wakes: Arc<Wakes>,
    /// How many polls of [`Step::Poll`] found the wait not over.
    pending: usize,
}

impl Waiting {
    /// Polls the wait unless a poll found it over, and tells whether it is
    /// over.
    fn poll(&mut self) -> bool {
        let Some(wait) = self.wait.as_mut() else {
            return true;
        };
        let waker = std::task::Waker::from(Arc::clone(&self.wakes));
        let over = wait.poll_unpin(&mut Context::from_waker(&waker)).is_ready();
        if over {
            self.wait = None;
        }
        over
    }
}

/// A new [`ConnectionScope`] after `steps`, in order.
fn the_scope_after(steps: &[Step]) -> ScopeAfterSteps {
    const HELD: &str = "a step after ReleaseTheScope only waits or polls";
    let mut scope = Some(ConnectionScope::new());
    let mut waits = Vec::new();
    let mut senders = Vec::new();
    let mut taken = Vec::new();
    for step in steps {
        match step {
            Step::Wait => waits.push(Waiting {
                wait: Some(scope.clone().expect(HELD).cancelled().boxed()),
                wakes: Arc::default(),
                pending: 0,
            }),
            Step::Poll => {
                for waiting in &mut waits {
                    if waiting.wait.is_some() && !waiting.poll() {
                        waiting.pending += 1;
                    }
                }
            }
            Step::Take => {
                let sender = scope.as_ref().expect(HELD).take_sender();
                taken.push(sender.is_some());
                senders.extend(sender);
            }
            Step::DropTaken => senders.clear(),
            Step::ReleaseTheScope => scope = None,
        }
    }
    // The handshake check of a dispatch reads `holds_its_sender`, so the
    // channel is read after it and after the last polls.
    let holds_its_sender = scope.as_ref().map(ConnectionScope::holds_its_sender);
    let waits = waits
        .iter_mut()
        .map(|waiting| Waited {
            pending: waiting.pending,
            wakes: waiting.wakes.0.load(std::sync::atomic::Ordering::SeqCst),
            over: waiting.poll(),
        })
        .collect();
    let built = scope.as_ref().map(ConnectionScope::has_a_channel);
    ScopeAfterSteps {
        built,
        holds_its_sender,
        taken,
        waits,
    }
}

lets_expect! {
    expect(the_scope_after(steps)) as the_cancellation_channel_of_a_dispatch {
        let steps: &[Step] = &[];
        to is_not_built_while_nothing_asks_for_it {
            equal(ScopeAfterSteps { built: Some(false), holds_its_sender: Some(true), taken: vec![], waits: vec![] })
        }
        // A Poll after a DropTaken polls as the read after the last step
        // does, so none follows one. Each waiting task holds the scope by
        // itself, so a second task does not change what ReleaseTheScope does.
        when a_task_waits_for_the_cancellation {
            let steps: &[Step] = &[Step::Wait];
            to is_built_and_keeps_the_task_waiting {
                equal(ScopeAfterSteps { built: Some(true), holds_its_sender: Some(true), taken: vec![], waits: vec![Waited { pending: 0, wakes: 0, over: false }] })
            }
            when and_then_the_task_is_polled {
                let steps: &[Step] = &[Step::Wait, Step::Poll];
                to keeps_the_task_waiting {
                    equal(ScopeAfterSteps { built: Some(true), holds_its_sender: Some(true), taken: vec![], waits: vec![Waited { pending: 1, wakes: 0, over: false }] })
                }
                when and_then_every_other_holder_releases_the_scope {
                    let steps: &[Step] = &[Step::Wait, Step::Poll, Step::ReleaseTheScope];
                    to keeps_the_task_waiting_without_a_wake {
                        equal(ScopeAfterSteps { built: None, holds_its_sender: None, taken: vec![], waits: vec![Waited { pending: 1, wakes: 0, over: false }] })
                    }
                }
            }
            when and_then_every_other_holder_releases_the_scope {
                let steps: &[Step] = &[Step::Wait, Step::ReleaseTheScope];
                to keeps_the_task_waiting {
                    equal(ScopeAfterSteps { built: None, holds_its_sender: None, taken: vec![], waits: vec![Waited { pending: 0, wakes: 0, over: false }] })
                }
            }
            when and_then_an_upgrade_takes_the_sender {
                let steps: &[Step] = &[Step::Wait, Step::Take];
                to keeps_the_task_waiting_while_the_upgrade_holds_it {
                    equal(ScopeAfterSteps { built: Some(true), holds_its_sender: Some(false), taken: vec![true], waits: vec![Waited { pending: 0, wakes: 0, over: false }] })
                }
                when and_then_the_upgrade_drops_it {
                    let steps: &[Step] = &[Step::Wait, Step::Take, Step::DropTaken];
                    to ends_the_wait_of_the_task {
                        equal(ScopeAfterSteps { built: Some(true), holds_its_sender: Some(false), taken: vec![true], waits: vec![Waited { pending: 0, wakes: 0, over: true }] })
                    }
                }
                when and_then_the_task_is_polled {
                    when and_then_the_upgrade_drops_it {
                        let steps: &[Step] = &[Step::Wait, Step::Take, Step::Poll, Step::DropTaken];
                        to wakes_the_task_and_ends_its_wait {
                            equal(ScopeAfterSteps { built: Some(true), holds_its_sender: Some(false), taken: vec![true], waits: vec![Waited { pending: 1, wakes: 1, over: true }] })
                        }
                    }
                }
                // A task of the function that waits from before the upgrade,
                // and the task of its output that waits from after it.
                when and_then_another_task_waits {
                    when and_then_the_upgrade_drops_it {
                        let steps: &[Step] = &[Step::Wait, Step::Take, Step::Wait, Step::DropTaken];
                        to ends_the_wait_of_each_task {
                            equal(ScopeAfterSteps { built: Some(true), holds_its_sender: Some(false), taken: vec![true], waits: vec![Waited { pending: 0, wakes: 0, over: true }, Waited { pending: 0, wakes: 0, over: true }] })
                        }
                    }
                    when and_then_the_tasks_are_polled {
                        when and_then_the_upgrade_drops_it {
                            let steps: &[Step] = &[Step::Wait, Step::Take, Step::Wait, Step::Poll, Step::DropTaken];
                            to wakes_each_task_and_ends_its_wait {
                                equal(ScopeAfterSteps { built: Some(true), holds_its_sender: Some(false), taken: vec![true], waits: vec![Waited { pending: 1, wakes: 1, over: true }, Waited { pending: 1, wakes: 1, over: true }] })
                            }
                        }
                    }
                }
            }
        }
        when an_upgrade_takes_the_sender {
            let steps: &[Step] = &[Step::Take];
            to is_built_and_gives_the_sender_away {
                equal(ScopeAfterSteps { built: Some(true), holds_its_sender: Some(false), taken: vec![true], waits: vec![] })
            }
            when and_then_another_upgrade_asks_for_it {
                let steps: &[Step] = &[Step::Take, Step::Take];
                to gives_the_second_upgrade_no_sender {
                    equal(ScopeAfterSteps { built: Some(true), holds_its_sender: Some(false), taken: vec![true, false], waits: vec![] })
                }
            }
            when and_then_a_task_waits {
                let steps: &[Step] = &[Step::Take, Step::Wait];
                to keeps_the_task_waiting_while_the_upgrade_holds_it {
                    equal(ScopeAfterSteps { built: Some(true), holds_its_sender: Some(false), taken: vec![true], waits: vec![Waited { pending: 0, wakes: 0, over: false }] })
                }
                when and_then_the_upgrade_drops_it {
                    let steps: &[Step] = &[Step::Take, Step::Wait, Step::DropTaken];
                    to ends_the_wait_of_the_task {
                        equal(ScopeAfterSteps { built: Some(true), holds_its_sender: Some(false), taken: vec![true], waits: vec![Waited { pending: 0, wakes: 0, over: true }] })
                    }
                }
                when and_then_the_task_is_polled {
                    when and_then_the_upgrade_drops_it {
                        let steps: &[Step] = &[Step::Take, Step::Wait, Step::Poll, Step::DropTaken];
                        to wakes_the_task_and_ends_its_wait {
                            equal(ScopeAfterSteps { built: Some(true), holds_its_sender: Some(false), taken: vec![true], waits: vec![Waited { pending: 1, wakes: 1, over: true }] })
                        }
                    }
                }
            }
            when and_then_the_upgrade_drops_it {
                let steps: &[Step] = &[Step::Take, Step::DropTaken];
                to stays_built_without_its_sender {
                    equal(ScopeAfterSteps { built: Some(true), holds_its_sender: Some(false), taken: vec![true], waits: vec![] })
                }
                when and_then_a_task_waits {
                    let steps: &[Step] = &[Step::Take, Step::DropTaken, Step::Wait];
                    to finds_the_wait_over {
                        equal(ScopeAfterSteps { built: Some(true), holds_its_sender: Some(false), taken: vec![true], waits: vec![Waited { pending: 0, wakes: 0, over: true }] })
                    }
                }
            }
        }
    }
}

lets_expect! {
    expect(exhausted(write, read)) as end_of_a_dead_transport {
        let write = Write::Open;
        let read = Read::Advanced;
        when the_transport_takes_writes {
            when a_frame_was_read { to goes_on { be_false } }
            when no_frame_was_read {
                let read = Read::Idle;
                to goes_on { be_false }
            }
            when the_input_had_no_room {
                let read = Read::Blocked;
                to goes_on { be_false }
            }
        }
        when the_transport_presses_back_on_writes {
            let write = Write::Full;
            when a_frame_was_read { to goes_on { be_false } }
            when no_frame_was_read {
                let read = Read::Idle;
                to goes_on { be_false }
            }
            when the_input_had_no_room {
                let read = Read::Blocked;
                to goes_on { be_false }
            }
        }
        when the_transport_is_dead {
            let write = Write::Dead;
            when a_frame_was_read { to goes_on { be_false } }
            when no_frame_was_read {
                let read = Read::Idle;
                to ends_the_exchange { be_true }
            }
            when the_input_had_no_room {
                let read = Read::Blocked;
                to ends_the_exchange { be_true }
            }
        }
    }
}

/// The limit of the messages of a connection in [`connection_farewell`].
const FAREWELL_LIMIT: usize = 64;

/// A Close frame with `code` and `description`.
fn closing_with(code: CloseCode, description: &str) -> Goodbye {
    Goodbye::Close(Some(CloseReason {
        code,
        description: Some(description.to_owned()),
    }))
}

// The variants of `End` are the table: `End` has no other (see its
// definition in `websocket.rs`), and `farewell` matches it without a
// wildcard arm.
lets_expect! {
    expect(end.farewell(FAREWELL_LIMIT)) as connection_farewell {
        let end = End::Gone;
        to says_nothing_and_waits_for_nothing { equal((Goodbye::Silent, Wait::Nothing)) }
        when the_client_closed_first {
            when without_a_reason {
                let end = End::PeerClosed(None);
                to answers_with_a_close_without_a_code_and_waits_for_nothing {
                    equal((Goodbye::Close(None), Wait::Nothing))
                }
            }
            when with_a_code_and_a_description {
                let end = End::PeerClosed(Some(CloseReason {
                    code: CloseCode::Normal,
                    description: Some("bye".to_owned()),
                }));
                to echoes_them_and_waits_for_nothing {
                    equal((closing_with(CloseCode::Normal, "bye"), Wait::Nothing))
                }
            }
        }
        when the_output_of_the_function_finished {
            let end = End::OutputFinished;
            to sends_a_close_without_a_code_and_waits_for_the_close_of_the_client {
                equal((Goodbye::Close(None), Wait::PeerClose))
            }
        }
        when the_output_of_the_function_ended_after_a_stop_of_its_scope {
            let end = End::Stopped(Stopped::Panicked);
            to closes_with_1011_without_a_reason_and_waits_for_the_close_of_the_client {
                equal((Goodbye::Close(Some(CloseReason { code: CloseCode::Error, description: None })), Wait::PeerClose))
            }
        }
        when the_output_of_the_function_ended_after_the_close_of_its_request_scope {
            let end = End::Stopped(Stopped::ScopeClosed);
            to closes_with_1001_without_a_reason_and_waits_for_the_close_of_the_client {
                equal((Goodbye::Close(Some(CloseReason { code: CloseCode::Away, description: None })), Wait::PeerClose))
            }
        }
        // One context for each variant of `ProtocolError`.
        when the_client_broke_the_protocol {
            when by_a_message_over_the_limit {
                let end = End::Violation(ProtocolError::Overflow);
                to closes_with_1009_and_waits_for_the_end_of_the_client {
                    equal((closing_with(CloseCode::Size, "message exceeds limit of 64 bytes"), Wait::PeerEnd))
                }
            }
            when by_invalid_text {
                let end = End::Violation(ProtocolError::InvalidUtf8);
                to closes_with_1007_and_waits_for_the_end_of_the_client {
                    equal((closing_with(CloseCode::Invalid, "text frame payload is not valid UTF-8"), Wait::PeerEnd))
                }
            }
            when by_reserved_bits {
                let end = End::Violation(ProtocolError::ReservedBits(0b100));
                to closes_with_1002_and_waits_for_the_end_of_the_client {
                    equal((closing_with(CloseCode::Protocol, "reserved frame bits without an extension"), Wait::PeerEnd))
                }
            }
            when by_a_frame_without_a_mask {
                let end = End::Violation(ProtocolError::UnmaskedFrame);
                to closes_with_1002_and_waits_for_the_end_of_the_client {
                    equal((closing_with(CloseCode::Protocol, "frame without a mask"), Wait::PeerEnd))
                }
            }
            when by_an_unknown_opcode {
                let end = End::Violation(ProtocolError::InvalidOpcode(3));
                to closes_with_1002_and_waits_for_the_end_of_the_client {
                    equal((closing_with(CloseCode::Protocol, "unknown frame opcode"), Wait::PeerEnd))
                }
            }
            when by_a_fragmented_control_frame {
                let end = End::Violation(ProtocolError::FragmentedControlFrame(ws::OpCode::Ping));
                to closes_with_1002_and_waits_for_the_end_of_the_client {
                    equal((closing_with(CloseCode::Protocol, "invalid control frame"), Wait::PeerEnd))
                }
            }
            when by_a_control_frame_longer_than_125_bytes {
                let end = End::Violation(ProtocolError::InvalidLength(126));
                to closes_with_1002_and_waits_for_the_end_of_the_client {
                    equal((closing_with(CloseCode::Protocol, "invalid control frame"), Wait::PeerEnd))
                }
            }
            when by_an_extended_length_that_is_not_its_shortest_form {
                let end = End::Violation(ProtocolError::InvalidLengthEncoding);
                to closes_with_1002_and_waits_for_the_end_of_the_client {
                    equal((closing_with(CloseCode::Protocol, "invalid extended frame length"), Wait::PeerEnd))
                }
            }
            when by_a_close_of_one_byte {
                let end = End::Violation(ProtocolError::InvalidClosePayload);
                to closes_with_1002_and_waits_for_the_end_of_the_client {
                    equal((closing_with(CloseCode::Protocol, "incomplete close code"), Wait::PeerEnd))
                }
            }
            when by_an_invalid_close_code {
                let end = End::Violation(ProtocolError::InvalidCloseCode(1006));
                to closes_with_1002_and_waits_for_the_end_of_the_client {
                    equal((closing_with(CloseCode::Protocol, "invalid close code"), Wait::PeerEnd))
                }
            }
            when by_a_fragment_without_a_fragmented_message {
                let end = End::Violation(ProtocolError::ContinuationNotStarted);
                to closes_with_1002_and_waits_for_the_end_of_the_client {
                    equal((closing_with(CloseCode::Protocol, "fragment not started"), Wait::PeerEnd))
                }
            }
            when by_a_data_frame_inside_a_fragmented_message {
                let end = End::Violation(ProtocolError::ContinuationStarted);
                to closes_with_1002_and_waits_for_the_end_of_the_client {
                    equal((closing_with(CloseCode::Protocol, "data frame interrupts a fragmented message"), Wait::PeerEnd))
                }
            }
            when by_a_masked_frame {
                let end = End::Violation(ProtocolError::MaskedFrame);
                to closes_with_1002_and_waits_for_the_end_of_the_client {
                    equal((closing_with(CloseCode::Protocol, "protocol error"), Wait::PeerEnd))
                }
            }
            when by_a_frame_after_a_close {
                let end = End::Violation(ProtocolError::Closed);
                to closes_with_1002_and_waits_for_the_end_of_the_client {
                    equal((closing_with(CloseCode::Protocol, "protocol error"), Wait::PeerEnd))
                }
            }
            when by_compressed_data_that_does_not_decompress {
                let end = End::Violation(ProtocolError::InvalidCompressedData);
                to closes_with_1002_and_waits_for_the_end_of_the_client {
                    equal((closing_with(CloseCode::Protocol, "protocol error"), Wait::PeerEnd))
                }
            }
        }
    }
}

/// The lengths of the description of a Close reason of a client: none, a
/// short one, the longest that a Close frame holds, and one byte more.
const DESCRIPTION_LENGTHS: [Option<usize>; 4] = [None, Some(3), Some(123), Some(124)];

/// No reason, and a reason with each `u16` code and a description of each
/// length of [`DESCRIPTION_LENGTHS`].
fn every_close_reason() -> Vec<Option<CloseReason>> {
    let mut reasons = vec![None];
    for code in 0..=u16::MAX {
        for length in DESCRIPTION_LENGTHS {
            reasons.push(Some(CloseReason {
                code: code.into(),
                description: length.map(|length| "a".repeat(length)),
            }));
        }
    }
    reasons
}

/// What a connection writes in answer to the Close frame of a client.
#[derive(Debug)]
struct CloseAnswer {
    /// Whether the codec of the connection decoded the Close frame of the
    /// client with this reason.
    sent: bool,
    /// The first frame that a client reads from what the connection wrote.
    first: Option<Frame>,
    /// The bytes that the connection wrote after that frame.
    rest: usize,
}

type CloseAnswers = Vec<(Option<CloseReason>, CloseAnswer)>;

/// Each of `reasons` with what a fresh connection codec writes for the
/// farewell of [`End::PeerClosed`] with it, after it read the Close frame
/// of a client with it.
fn answers_to_closes(reasons: Vec<Option<CloseReason>>) -> CloseAnswers {
    reasons
        .into_iter()
        .map(|reason| {
            let answer = answer_to_close(&reason);
            (reason, answer)
        })
        .collect()
}

/// What a fresh connection codec writes for the farewell of
/// [`End::PeerClosed`] with `reason`, after it read the Close frame of a
/// client with `reason`.
fn answer_to_close(reason: &Option<CloseReason>) -> CloseAnswer {
    let codec = connection_codec(FAREWELL_LIMIT);
    let payload = reason.as_ref().map_or_else(Vec::new, |reason| {
        let description = reason.description.as_deref().unwrap_or("");
        [
            &u16::from(reason.code).to_be_bytes()[..],
            description.as_bytes(),
        ]
        .concat()
    });
    let mut input = NBytesMut::copy_from_slice(client::client_frame(0x88, &payload));
    let decoded = codec.decode(&mut input);
    let sent = matches!(decoded, Ok(Some(Frame::Close(decoded))) if decoded == *reason);
    let farewell = match End::PeerClosed(reason.clone()).farewell(FAREWELL_LIMIT) {
        (Goodbye::Close(farewell), _) => farewell,
        (Goodbye::Silent, _) => panic!("the Close of a client is answered with a Close"),
    };
    let (first, rest) = close_read_by_a_client(&codec, farewell);
    CloseAnswer { sent, first, rest }
}

/// The first frame that a client reads from what `codec` writes for a
/// Close with `reason`, and the bytes that `codec` wrote after that frame.
fn close_read_by_a_client(
    codec: &ConnectionCodec,
    reason: Option<CloseReason>,
) -> (Option<Frame>, usize) {
    let mut written = BytePages::default();
    let _ = codec.encode(Message::Close(reason), &mut written);
    let mut output = NBytesMut::copy_from_slice(written.freeze());
    // After a Close frame, the decoder of ntex discards what is left, so it
    // reads one frame only.
    let first = ws::Codec::new()
        .set_client_mode()
        .decode(&mut output)
        .ok()
        .flatten();
    (first, output.len())
}

/// Each answer is one Close frame and nothing after it; the failure counts
/// the cells whose answer is not and writes out the first ten.
fn each_be_one_close_frame(answers: &CloseAnswers) -> AssertionResult {
    let cells: Vec<String> = answers
        .iter()
        .filter(|(_, answer)| !matches!(answer.first, Some(Frame::Close(_))) || answer.rest != 0)
        .map(|(reason, answer)| format!("{reason:?}: {answer:?}"))
        .collect();
    if cells.is_empty() {
        return Ok(());
    }
    let mut lines = vec![format!("{} cells", cells.len())];
    lines.extend(cells.into_iter().take(10));
    Err(AssertionError::new(lines))
}

/// A reason that a client sent, the first frame of the answer to it and
/// the bytes written after that frame.
type Unechoed = (Option<CloseReason>, Option<Frame>, usize);

/// Of the answers to the reasons that the client sent, those that are not
/// one Close frame with that reason are `expected`, in order.
fn answer_otherwise_only(expected: Vec<Unechoed>) -> impl Fn(&CloseAnswers) -> AssertionResult {
    move |answers| {
        let unechoed: Vec<Unechoed> = answers
            .iter()
            .filter(|(reason, answer)| {
                answer.sent
                    && (answer.first != Some(Frame::Close(reason.clone())) || answer.rest != 0)
            })
            .map(|(reason, answer)| (reason.clone(), answer.first.clone(), answer.rest))
            .collect();
        if unechoed == expected {
            Ok(())
        } else {
            Err(AssertionError::new(vec![format!(
                "expected {expected:?}, got {unechoed:?}"
            )]))
        }
    }
}

/// The reason with the code 1010 and a description of `length` bytes, if
/// any, with the answer of one Close frame with the code 1000 and no
/// description.
fn answered_with_1000(length: Option<usize>) -> Unechoed {
    let reason = CloseReason {
        code: CloseCode::Extension,
        description: length.map(|length| "a".repeat(length)),
    };
    let answer = CloseReason {
        code: CloseCode::Normal,
        description: None,
    };
    (Some(reason), Some(Frame::Close(Some(answer))), 0)
}

// A cell is a reason of `every_close_reason`; the codec of the connection
// decides which of them a client can send.
lets_expect! {
    expect(answers_to_closes(every_close_reason())) as the_answer_of_a_connection_to_the_close_of_a_client {
        to is_one_close_frame_for_each_reason { each_be_one_close_frame }
        to echoes_each_reason_a_client_sends_but_answers_1010_with_1000_without_a_description {
            answer_otherwise_only(vec![answered_with_1000(None), answered_with_1000(Some(3)), answered_with_1000(Some(123))])
        }
    }
}

/// Each variant of `ProtocolError`, with the largest value of its data; a
/// variant that ntex adds belongs here and in [`code_of`].
const REFUSALS: [ProtocolError; 15] = [
    ProtocolError::UnmaskedFrame,
    ProtocolError::MaskedFrame,
    ProtocolError::InvalidOpcode(u8::MAX),
    ProtocolError::ReservedBits(u8::MAX),
    ProtocolError::FragmentedControlFrame(ws::OpCode::Ping),
    ProtocolError::InvalidLength(usize::MAX),
    ProtocolError::InvalidLengthEncoding,
    ProtocolError::InvalidCloseCode(u16::MAX),
    ProtocolError::InvalidClosePayload,
    ProtocolError::InvalidUtf8,
    ProtocolError::Closed,
    ProtocolError::Overflow,
    ProtocolError::ContinuationNotStarted,
    ProtocolError::ContinuationStarted,
    ProtocolError::InvalidCompressedData,
];

/// The code of RFC 6455, section 7.4.1, for the class of the check that
/// `error` failed: size, UTF-8, or any other check of the protocol.
fn code_of(error: ProtocolError) -> CloseCode {
    match error {
        ProtocolError::Overflow => CloseCode::Size,
        ProtocolError::InvalidUtf8 => CloseCode::Invalid,
        ProtocolError::UnmaskedFrame
        | ProtocolError::MaskedFrame
        | ProtocolError::InvalidOpcode(_)
        | ProtocolError::ReservedBits(_)
        | ProtocolError::FragmentedControlFrame(_)
        | ProtocolError::InvalidLength(_)
        | ProtocolError::InvalidLengthEncoding
        | ProtocolError::InvalidCloseCode(_)
        | ProtocolError::InvalidClosePayload
        | ProtocolError::Closed
        | ProtocolError::ContinuationNotStarted
        | ProtocolError::ContinuationStarted
        | ProtocolError::InvalidCompressedData => CloseCode::Protocol,
    }
}

/// A refusal, the reason that the farewell of the connection says for it,
/// the first frame that a client reads from what the connection wrote, and
/// the bytes written after that frame.
type ReadAfterRefusal = (ProtocolError, Option<CloseReason>, Option<Frame>, usize);

type ReadAfterRefusals = Vec<ReadAfterRefusal>;

/// Each of [`REFUSALS`] with the reason that the farewell of
/// [`End::Violation`] with it says under `limit`, and what a client reads
/// from what a fresh connection codec with `limit` writes for that reason.
fn read_after_each_refusal(limit: usize) -> ReadAfterRefusals {
    REFUSALS
        .into_iter()
        .map(|error| {
            let codec = connection_codec(limit);
            let reason = match End::Violation(error).farewell(limit) {
                (Goodbye::Close(reason), _) => reason,
                (Goodbye::Silent, _) => panic!("a refused frame is answered with a Close"),
            };
            let (first, rest) = close_read_by_a_client(&codec, reason.clone());
            (error, reason, first, rest)
        })
        .collect()
}

/// Each refusal is read as one Close frame with the reason that the
/// connection says, which holds the code of its class and a description,
/// and nothing is written after it; the failure counts the cells that are
/// not and writes out the first ten.
fn each_be_one_close_frame_with_the_code_of_its_refusal_and_a_description(
    read: &ReadAfterRefusals,
) -> AssertionResult {
    let cells: Vec<String> = read
        .iter()
        .filter(|(error, said, first, rest)| {
            let described = matches!(
                said,
                Some(CloseReason { code, description: Some(description) })
                    if *code == code_of(*error) && !description.is_empty()
            );
            !described || *first != Some(Frame::Close(said.clone())) || *rest != 0
        })
        .map(|cell| format!("{cell:?}"))
        .collect();
    if cells.is_empty() {
        return Ok(());
    }
    let mut lines = vec![format!("{} cells", cells.len())];
    lines.extend(cells.into_iter().take(10));
    Err(AssertionError::new(lines))
}

// For a client whose frame a connection refused: one Close frame that says
// with the code of RFC 6455, section 7.4.1, and a description why. A cell is
// a variant of `REFUSALS`; the longest decimal limit is the one boundary of
// the length of a description, as shorter limits reach the wire.
lets_expect! {
    expect(read_after_each_refusal(usize::MAX)) as what_a_client_reads_after_the_refusal_of_its_frame_under_the_largest_limit {
        to is_one_close_frame_with_the_code_and_a_description_of_each_refusal_of_the_codec {
            each_be_one_close_frame_with_the_code_of_its_refusal_and_a_description
        }
    }
}

/// The cause of a [`ScopeStop`] that is marked with each cause of `marks`
/// in turn.
fn the_cause_after(marks: &[Stopped]) -> Option<Stopped> {
    let stop = ScopeStop::default();
    for cause in marks {
        stop.clone().mark(*cause);
    }
    stop.cause()
}

lets_expect! {
    expect(the_cause_after(marks)) as the_cause_of_a_scope_stop {
        let marks: &[Stopped] = &[];
        to is_none_while_it_is_not_marked { equal(None) }
        when it_is_marked_for_a_panic {
            let marks: &[Stopped] = &[Stopped::Panicked];
            to is_the_panic { equal(Some(Stopped::Panicked)) }
            when and_then_for_the_close_of_the_request_scope {
                let marks: &[Stopped] = &[Stopped::Panicked, Stopped::ScopeClosed];
                to stays_the_panic { equal(Some(Stopped::Panicked)) }
            }
        }
        when it_is_marked_for_the_close_of_the_request_scope {
            let marks: &[Stopped] = &[Stopped::ScopeClosed];
            to is_the_close { equal(Some(Stopped::ScopeClosed)) }
            when and_then_for_a_panic {
                let marks: &[Stopped] = &[Stopped::ScopeClosed, Stopped::Panicked];
                to becomes_the_panic { equal(Some(Stopped::Panicked)) }
            }
        }
    }
}

lets_expect! {
    expect(Connection::new::<ServerFnError>(&LeptosServerFnConfig::new(), None, ScopeStop::default()).0.closing_wait) as the_closing_wait_of_a_connection {
        to is_one_second_by_default { equal(ntex::time::Millis(1_000)) }
    }
}
