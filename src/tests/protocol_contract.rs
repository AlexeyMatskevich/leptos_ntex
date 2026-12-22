use super::*;
use crate::{LeptosServerFnConfig, NtexRequest, handle_server_fns};
use futures::{SinkExt, StreamExt};
use lets_expect::*;
use ntex::{
    http::StatusCode,
    web::{self, App, test},
    ws,
};
use server_fn::{ServerFn, error::ServerFnError};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use support::{
    http::{Call, Head},
    wire::{self, Delimiter, End, Framing, MemoryPeer, TcpPeer, Version},
    ws::{Frame, client_frame},
};

#[derive(Debug, PartialEq)]
struct HandshakeObservation {
    status: u16,
    subprotocol: Option<String>,
}

async fn configured_handshake(configured: Option<&'static str>) -> HandshakeObservation {
    let server = echo_server(LeptosServerFnConfig {
        ws_subprotocol: configured,
        ..Default::default()
    })
    .await;
    let call =
        support::ws::handshake(EchoWebsocket::PATH).header("sec-websocket-protocol", "chat,");
    let mut peer = TcpPeer::connect(server.addr());
    peer.send(&wire::request(
        &call,
        Version::Http11,
        Framing::ContentLength,
    ))
    .expect("the server takes the handshake");
    let head = peer.response(&call).head;
    HandshakeObservation {
        status: head.status,
        subprotocol: head.field("sec-websocket-protocol"),
    }
}

lets_expect! {
    expect(support::runtime::run(move || configured_handshake(configured))) as configured_subprotocol_response {
        let configured = Some("chat");
        to selects_the_matching_valid_protocol {
            have(status) equal(101), have(subprotocol) equal(Some("chat".to_owned()))
        }
        when the_configured_protocol_is_empty {
            let configured = Some("");
            to upgrades_without_a_selected_protocol { have(status) equal(101), have(subprotocol) be_none }
        }
        when the_configured_protocol_is_not_a_token {
            let configured = Some("bad token");
            to upgrades_without_a_selected_protocol { have(status) equal(101), have(subprotocol) be_none }
        }
        when no_protocol_is_configured {
            let configured = None;
            to upgrades_without_a_selected_protocol { have(status) equal(101), have(subprotocol) be_none }
        }
    }
}

/// Whether the body of `probed_websocket` ran: the route that serves the
/// function provides one through its context.
#[derive(Clone)]
struct BodyRan(Arc<AtomicBool>);

#[server(
    name = ProbedWebsocket,
    prefix = "/api",
    endpoint = "probed_websocket",
    protocol = server_fn::Websocket<server_fn::codec::JsonEncoding, server_fn::codec::JsonEncoding>,
    server = crate::NtexServerFnBackend
)]
async fn probed_websocket(
    input: server_fn::BoxedStream<String, ServerFnError>,
) -> Result<server_fn::BoxedStream<String, ServerFnError>, ServerFnError> {
    if let Some(BodyRan(ran)) = use_context::<BodyRan>() {
        ran.store(true, Ordering::SeqCst);
    }
    Ok(input)
}

/// A handshake: the one of `support::ws::handshake`, or one that differs
/// from it in a line other than `connection` as its variant names.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Handshake {
    Valid,
    WithVersion(&'static str),
    WithoutVersion,
    WithTwoVersionLines,
    WithUpgrade(&'static str),
    WithKey(&'static str),
    WithoutKey,
    WithTwoKeyLines,
    WithSubprotocols(&'static str),
}

/// The handshakes of the axis of the other requirements of [`Shape`]: the
/// valid one, and one that misses one requirement after the `connection`
/// line.
const RESTS: [Handshake; 6] = [
    Handshake::Valid,
    Handshake::WithUpgrade("notwebsocket"),
    Handshake::WithoutVersion,
    Handshake::WithVersion("99"),
    Handshake::WithKey("x"),
    Handshake::WithSubprotocols("invalid protocol"),
];

/// The value of the `connection` line of a handshake.
#[derive(Clone, Copy, Debug, PartialEq)]
enum ConnectionLine {
    /// `upgrade`, the line of `support::ws::handshake`.
    Upgrade,
    /// `keep-alive, Upgrade`.
    KeepAliveAndUpgrade,
    /// `uPgRaDe`.
    UpgradeInMixedCase,
    /// `keep-alive`, without the token `upgrade`.
    KeepAlive,
}

impl ConnectionLine {
    const ALL: [Self; 4] = [
        Self::Upgrade,
        Self::KeepAliveAndUpgrade,
        Self::UpgradeInMixedCase,
        Self::KeepAlive,
    ];

    /// The values that list the token `upgrade`.
    const ASKING_FOR_AN_UPGRADE: [Self; 3] = [
        Self::Upgrade,
        Self::KeepAliveAndUpgrade,
        Self::UpgradeInMixedCase,
    ];

    fn value(self) -> &'static str {
        match self {
            Self::Upgrade => "upgrade",
            Self::KeepAliveAndUpgrade => "keep-alive, Upgrade",
            Self::UpgradeInMixedCase => "uPgRaDe",
            Self::KeepAlive => "keep-alive",
        }
    }
}

/// The body that a handshake declares. `wire::request` writes its
/// `content-length` line after the other lines, so after the `upgrade`
/// line.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Declared {
    /// No `content-length` line.
    Nothing,
    /// `content-length: 0`.
    Empty,
    /// `content-length: 5` and the body `hello`.
    Hello,
}

impl Declared {
    const ALL: [Self; 3] = [Self::Nothing, Self::Empty, Self::Hello];
}

/// A handshake by its axes: the version it is sent in, its `connection`
/// line, the body it declares, and its other lines. The method is not an
/// axis: the route of server functions refuses a method that the function
/// at the path does not take before the handshake is checked.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Shape {
    version: Version,
    connection: ConnectionLine,
    declared: Declared,
    rest: Handshake,
}

impl Shape {
    /// `rest` in HTTP/1.1, with the `connection` line of
    /// `support::ws::handshake` and no body.
    fn of(rest: Handshake) -> Self {
        Self {
            version: Version::Http11,
            connection: ConnectionLine::Upgrade,
            declared: Declared::Nothing,
            rest,
        }
    }
}

/// Each shape of the product of `versions`, `connections`,
/// [`Declared::ALL`] and `rests`, with the item of `rests` that it takes.
fn product<T: Clone>(
    versions: &[Version],
    connections: &[ConnectionLine],
    rests: &[(Handshake, T)],
) -> Vec<(Shape, T)> {
    let mut shapes = Vec::new();
    for &version in versions {
        for &connection in connections {
            for declared in Declared::ALL {
                for (rest, item) in rests {
                    let shape = Shape {
                        version,
                        connection,
                        declared,
                        rest: *rest,
                    };
                    shapes.push((shape, item.clone()));
                }
            }
        }
    }
    shapes
}

/// `call` with the values of its lines `name` replaced by `value`.
///
/// # Panics
///
/// When `call` has no line `name`, through [`with_line`].
fn replaced(mut call: Call, name: &str, value: &str) -> Call {
    with_line(&call, name);
    for (line, bytes) in &mut call.headers {
        if line == name {
            *bytes = value.as_bytes().to_vec();
        }
    }
    call
}

/// `call` without its lines `name`.
///
/// # Panics
///
/// When `call` has no line `name`, through [`with_line`].
fn without(mut call: Call, name: &str) -> Call {
    with_line(&call, name);
    call.headers.retain(|(line, _)| line != name);
    call
}

/// Fails the leaf when `call` has no line `name`: the variants of
/// [`Handshake`] that edit a line are written for the lines of
/// `support::ws::handshake`, and a variant that edits a line that the
/// handshake does not have would send that handshake unchanged.
fn with_line(call: &Call, name: &str) {
    assert!(
        call.headers.iter().any(|(line, _)| line == name),
        "the variants of Handshake edit the lines of support::ws::handshake; revisit them for a handshake without the line {name}"
    );
}

/// The call of `shape` to `target` and the version it is sent in.
fn sent(shape: Shape, target: &str) -> (Call, Version) {
    let call = support::ws::handshake(target);
    let call = match shape.rest {
        Handshake::Valid => call,
        Handshake::WithVersion(version) => replaced(call, "sec-websocket-version", version),
        Handshake::WithoutVersion => without(call, "sec-websocket-version"),
        Handshake::WithTwoVersionLines => call.header("sec-websocket-version", "13"),
        Handshake::WithUpgrade(upgrade) => replaced(call, "upgrade", upgrade),
        Handshake::WithKey(key) => replaced(call, "sec-websocket-key", key),
        Handshake::WithoutKey => without(call, "sec-websocket-key"),
        Handshake::WithTwoKeyLines => call.header("sec-websocket-key", support::ws::KEY),
        Handshake::WithSubprotocols(list) => call.header("sec-websocket-protocol", list),
    };
    let call = replaced(call, "connection", shape.connection.value());
    let call = match shape.declared {
        Declared::Nothing => call,
        Declared::Empty => call.body([Vec::<u8>::new()]),
        Declared::Hello => call.body([b"hello".to_vec()]),
    };
    (call, shape.version)
}

/// What a client sees of the answer to a handshake, and whether the body
/// of the function had run when the head of the answer arrived.
#[derive(Clone, Debug, PartialEq)]
struct Answer {
    status: u16,
    reason: String,
    /// The values of the `sec-websocket-version` lines.
    versions: Vec<String>,
    body_ran: bool,
}

/// The head of the answer to `shape`, sent to the probed function in
/// memory, and whether the body of the function had run when it arrived.
fn answer_head(shape: Shape) -> (Head, bool) {
    let (call, version) = sent(shape, ProbedWebsocket::PATH);
    answer_head_to(call, version)
}

/// The head of the answer to `call`, sent in `version` to the probed
/// function in memory, and whether the body of the function had run when
/// it arrived.
fn answer_head_to(call: Call, version: Version) -> (Head, bool) {
    support::runtime::run(move || async move {
        let ran = Arc::new(AtomicBool::new(false));
        let probe = BodyRan(Arc::clone(&ran));
        let mut peer = MemoryPeer::serve(App::new().route(
            "/api/{tail}*",
            crate::handle_server_fns_with_context(move || provide_context(probe.clone())),
        ))
        .await;
        peer.send(&wire::request(&call, version, Framing::ContentLength));
        let head = peer.response(&call).await.head;
        (head, ran.load(Ordering::SeqCst))
    })
}

/// The answer to `shape`, sent to the probed function in memory.
fn answered(shape: Shape) -> Answer {
    let (head, body_ran) = answer_head(shape);
    Answer {
        status: head.status,
        versions: head.lines("sec-websocket-version"),
        reason: head.reason,
        body_ran,
    }
}

/// What a client sees of the refusal of a handshake for its method, and
/// whether the body of the function had run when the head of the answer
/// arrived.
#[derive(Clone, Debug, PartialEq)]
struct MethodRefusal {
    status: u16,
    /// The values of the `allow` lines.
    allow: Vec<String>,
    body_ran: bool,
}

/// The methods other than `GET` that send the lines of a handshake; `HEAD`
/// is not among them, as in `server_function_dispatch`.
const OTHER_METHODS: [&str; 6] = ["POST", "PUT", "DELETE", "PATCH", "OPTIONS", "PURGE"];

/// Which of the two lines that ask for an upgrade to WebSocket a request
/// has: `connection: upgrade` and `upgrade: websocket`.
#[derive(Clone, Copy, Debug, PartialEq)]
enum UpgradeLines {
    Both,
    /// `upgrade: websocket` with `connection: keep-alive`.
    WithoutTheConnection,
    /// `connection: upgrade` alone.
    WithoutTheUpgrade,
}

impl UpgradeLines {
    /// `call`, which has both lines, with these.
    fn of(self, call: Call) -> Call {
        match self {
            Self::Both => call,
            Self::WithoutTheConnection => {
                replaced(call, "connection", ConnectionLine::KeepAlive.value())
            }
            Self::WithoutTheUpgrade => without(call, "upgrade"),
        }
    }
}

/// The answer to the lines of `support::ws::handshake`, of which those that
/// ask for the upgrade are `lines`, sent in HTTP/1.1 with `method` and
/// without a body to the probed function in memory.
fn answered_in(method: &'static str, lines: UpgradeLines) -> MethodRefusal {
    let call = lines.of(Call {
        method,
        ..support::ws::handshake(ProbedWebsocket::PATH)
    });
    let (head, body_ran) = answer_head_to(call, Version::Http11);
    MethodRefusal {
        status: head.status,
        allow: head.lines("allow"),
        body_ran,
    }
}

/// `method` with the refusal of 405 that allows `GET`, before the function
/// ran.
fn refused_allowing_get(method: &'static str) -> (&'static str, MethodRefusal) {
    let refusal = MethodRefusal {
        status: 405,
        allow: vec!["GET".to_owned()],
        body_ran: false,
    };
    (method, refusal)
}

/// `method` with the refusal of ntex: 400 without an `allow` line, before
/// the function ran.
fn refused_by_ntex(method: &'static str) -> (&'static str, MethodRefusal) {
    let refusal = MethodRefusal {
        status: 400,
        allow: vec![],
        body_ran: false,
    };
    (method, refusal)
}

/// Each of [`OTHER_METHODS`] with [`answered_in`] it with `lines`.
fn answered_in_each_other_method(lines: UpgradeLines) -> Vec<(&'static str, MethodRefusal)> {
    OTHER_METHODS
        .iter()
        .map(|&method| (method, answered_in(method, lines)))
        .collect()
}

/// The status and the body of the answer to a call of [`EchoName`], a
/// function of `POST`, with `name=Alice` and `lines`, sent in HTTP/1.1.
fn answer_to_a_form_post(lines: UpgradeLines) -> (u16, String) {
    support::runtime::run(move || async move {
        let call = lines
            .of(Call::post(EchoName::PATH)
                .header("host", "example.test")
                .header("connection", "upgrade")
                .header("upgrade", "websocket"))
            .header("content-type", "application/x-www-form-urlencoded")
            .header("accept", "application/json")
            .body(["name=Alice"]);
        let mut peer =
            MemoryPeer::serve(App::new().route("/api/{tail}*", handle_server_fns())).await;
        peer.send(&wire::request(
            &call,
            Version::Http11,
            Framing::ContentLength,
        ));
        let answer = peer.response(&call).await;
        let body = match answer.body {
            wire::Body::Complete(body) => String::from_utf8_lossy(&body).into_owned(),
            wire::Body::Forbidden => String::new(),
        };
        (answer.head.status, body)
    })
}

/// The values of the `connection` lines of the answer to `shape`, sent to
/// the probed function in memory.
fn connection_lines(shape: Shape) -> Vec<String> {
    answer_head(shape).0.lines("connection")
}

/// The shapes of [`product`] for `versions`, `connections` and `rests`
/// whose answer is not the answer that `rests` gives for their handshake,
/// each with its answer.
fn answered_otherwise(
    versions: &[Version],
    connections: &[ConnectionLine],
    rests: &[(Handshake, Answer)],
) -> Vec<(Shape, Answer)> {
    product(versions, connections, rests)
        .into_iter()
        .filter_map(|(shape, expected)| {
            let answer = answered(shape);
            (answer != expected).then_some((shape, answer))
        })
        .collect()
}

/// A `101` answer with no `sec-websocket-version` line, whose head arrived
/// after the body of the function had run.
fn switched() -> Answer {
    Answer {
        status: 101,
        reason: "Switching Protocols".to_owned(),
        versions: vec![],
        body_ran: true,
    }
}

/// A `400` answer with `reason` and no `sec-websocket-version` line, whose
/// head arrived while the body of the function had not run.
fn refused(reason: &str) -> Answer {
    Answer {
        status: 400,
        reason: reason.to_owned(),
        versions: vec![],
        body_ran: false,
    }
}

/// A `400` answer that refuses the version of the handshake and names
/// version 13 in its one `sec-websocket-version` line, whose head arrived
/// while the body of the function had not run.
fn refused_for_its_version() -> Answer {
    Answer {
        status: 400,
        reason: "Unsupported version".to_owned(),
        versions: vec!["13".to_owned()],
        body_ran: false,
    }
}

/// Each of `versions` with the answer to the handshake of
/// `support::ws::handshake` whose one `sec-websocket-version` line holds
/// that value.
fn answered_for_each(versions: Vec<&'static str>) -> Vec<(&'static str, Answer)> {
    versions
        .into_iter()
        .map(|version| {
            (
                version,
                answered(Shape::of(Handshake::WithVersion(version))),
            )
        })
        .collect()
}

/// A request that a handler receives from ntex.
#[derive(Clone, Copy, Debug)]
enum Received {
    /// The HTTP/1 service of ntex decoded the call of the handshake of the
    /// shape, in its version.
    Decoded(Shape),
    /// The HTTP/1 service of ntex decoded `GET /` with `connection:
    /// upgrade` and no `upgrade` line.
    DecodedWithAConnectionUpgradeLineOnly,
    /// The HTTP/1 service of ntex decoded `GET /` without `connection` and
    /// `upgrade` lines.
    DecodedPlain,
    /// The test request builder of ntex built `GET /` with `connection:
    /// upgrade` and no peer address.
    Built,
    /// The test request builder of ntex built `GET /` with `connection:
    /// upgrade` and a peer address.
    BuiltWithAPeerAddress,
}

/// What a handler finds in a request: whether ntex flagged it as an
/// upgrade, whether it has a connection, whether `take_io` returned a
/// connection, and whether it has a connection after that `take_io`.
#[derive(Clone, Debug, PartialEq)]
struct Handed {
    upgrade: bool,
    connection: bool,
    taken: bool,
    connection_after_take_io: bool,
}

impl Handed {
    /// What a handler finds in `request`, read in the order of the fields.
    fn of(request: &web::HttpRequest) -> Self {
        let upgrade = request.head().upgrade();
        let connection = request.io().is_some();
        let taken = request.head().take_io().is_some();
        let connection_after_take_io = request.io().is_some();
        Self {
            upgrade,
            connection,
            taken,
            connection_after_take_io,
        }
    }
}

/// What a handler finds in `received`. A decoded request reaches the
/// handler through the HTTP/1 service of ntex with the control service of
/// ntex; a control service of an application is outside this table.
fn handed(received: Received) -> Handed {
    let (call, version) = match received {
        Received::Decoded(shape) => sent(shape, "/"),
        Received::DecodedWithAConnectionUpgradeLineOnly => (
            Call::get("/")
                .header("host", "example.test")
                .header("connection", "upgrade"),
            Version::Http11,
        ),
        Received::DecodedPlain => (
            Call::get("/").header("host", "example.test"),
            Version::Http11,
        ),
        Received::Built => {
            let request = test::TestRequest::default()
                .header(ntex::http::header::CONNECTION, "upgrade")
                .to_http_request();
            return Handed::of(&request);
        }
        Received::BuiltWithAPeerAddress => {
            return support::runtime::run(move || async move {
                let request = test::TestRequest::default()
                    .peer_addr("203.0.113.7:40000".parse().unwrap())
                    .header(ntex::http::header::CONNECTION, "upgrade")
                    .to_http_request();
                Handed::of(&request)
            });
        }
    };
    support::runtime::run(move || async move {
        let (record, mut recorded) = futures::channel::mpsc::unbounded();
        let peer = MemoryPeer::serve(App::new().route(
            "/{tail}*",
            web::get().to(move |request: web::HttpRequest| {
                let record = record.clone();
                async move {
                    let _ = record.unbounded_send(Handed::of(&request));
                    web::HttpResponse::Ok().build()
                }
            }),
        ))
        .await;
        peer.send(&wire::request(&call, version, Framing::ContentLength));
        support::runtime::within("the request reaching the handler", recorded.next())
            .await
            .expect("the handler records the request")
    })
}

/// The shapes of [`product`] for `versions`, `connections` and the valid
/// handshake in which a handler finds other than `expected`, each with what
/// it finds.
fn handed_otherwise(
    versions: &[Version],
    connections: &[ConnectionLine],
    expected: Handed,
) -> Vec<(Shape, Handed)> {
    product(versions, connections, &[(Handshake::Valid, expected)])
        .into_iter()
        .filter_map(|(shape, expected)| {
            let found = handed(Received::Decoded(shape));
            (found != expected).then_some((shape, found))
        })
        .collect()
}

lets_expect! {
    // For a client of WebSocket: a handshake that RFC 6455, section 4.2.1,
    // accepts switches protocols, and any other is refused before the
    // function runs.
    expect(answered(Shape::of(handshake))) as a_handshake_to_a_websocket_function {
        let handshake = Handshake::Valid;
        to switches_protocols_after_the_function_ran { equal(switched()) }
        when the_upgrade_line_lists_websocket_in_another_case_after_another_protocol {
            let handshake = Handshake::WithUpgrade("h2c, WebSocket");
            to switches_protocols_after_the_function_ran { equal(switched()) }
        }
        when the_client_offers_a_valid_subprotocol {
            let handshake = Handshake::WithSubprotocols("json");
            to switches_protocols_after_the_function_ran { equal(switched()) }
        }
        when the_version_line_is_repeated {
            let handshake = Handshake::WithTwoVersionLines;
            to is_refused_with_the_supported_version_before_the_function_runs {
                equal(refused_for_its_version())
            }
        }
        when the_key_line_is_repeated {
            let handshake = Handshake::WithTwoKeyLines;
            to is_refused_for_its_key_before_the_function_runs { equal(refused("Handshake error")) }
        }
        when the_key_line_is_missing {
            let handshake = Handshake::WithoutKey;
            to is_refused_for_its_key_before_the_function_runs { equal(refused("Handshake error")) }
        }
        when the_key_holds_15_bytes {
            let handshake = Handshake::WithKey("dGhlIHNhbXBsZSBub25j");
            to is_refused_for_its_key_before_the_function_runs { equal(refused("Handshake error")) }
        }
        when the_key_holds_17_bytes {
            let handshake = Handshake::WithKey("dGhlIHNhbXBsZSBub25jZSE=");
            to is_refused_for_its_key_before_the_function_runs { equal(refused("Handshake error")) }
        }
        when the_key_holds_16_bytes_without_its_padding {
            let handshake = Handshake::WithKey("dGhlIHNhbXBsZSBub25jZQ");
            to is_refused_for_its_key_before_the_function_runs { equal(refused("Handshake error")) }
        }
        when the_key_holds_a_character_outside_the_alphabet_of_base64 {
            let handshake = Handshake::WithKey("-GhlIHNhbXBsZSBub25jZQ==");
            to is_refused_for_its_key_before_the_function_runs { equal(refused("Handshake error")) }
        }
    }
    expect(answered_otherwise(&versions, &connections, &rests)) as the_handshakes_to_a_websocket_function_by_version_connection_line_and_declared_body {
        let versions = [Version::Http11];
        let connections = ConnectionLine::ASKING_FOR_AN_UPGRADE;
        let rests = [(Handshake::Valid, switched())];
        to switch_protocols_after_the_function_ran { equal(Vec::<(Shape, Answer)>::new()) }
        when another_requirement_is_missed {
            let rests = [
                (Handshake::WithUpgrade("notwebsocket"), refused("No WebSocket UPGRADE header found")),
                (Handshake::WithoutVersion, refused("Websocket version header is required")),
                (Handshake::WithVersion("99"), refused_for_its_version()),
                (Handshake::WithKey("x"), refused("Handshake error")),
                (Handshake::WithSubprotocols("invalid protocol"), refused("Invalid Sec-WebSocket-Protocol")),
            ];
            to are_refused_for_that_requirement_before_the_function_runs {
                equal(Vec::<(Shape, Answer)>::new())
            }
        }
        when the_connection_line_does_not_ask_for_an_upgrade {
            let connections = [ConnectionLine::KeepAlive];
            let rests = [
                Handshake::Valid,
                Handshake::WithoutVersion,
                Handshake::WithVersion("99"),
                Handshake::WithKey("x"),
                Handshake::WithSubprotocols("invalid protocol"),
            ]
            .map(|rest| (rest, refused("No CONNECTION upgrade")));
            to are_refused_for_their_connection_line_before_the_function_runs {
                equal(Vec::<(Shape, Answer)>::new())
            }
            when the_upgrade_line_names_another_protocol {
                let rests = [(Handshake::WithUpgrade("notwebsocket"), refused("No WebSocket UPGRADE header found"))];
                to are_refused_for_their_upgrade_line_before_the_function_runs {
                    equal(Vec::<(Shape, Answer)>::new())
                }
            }
        }
        when the_request_is_http_1_0 {
            let versions = [Version::Http10];
            let connections = ConnectionLine::ALL;
            let rests = RESTS.map(|rest| (rest, refused("WebSocket requires HTTP/1.1")));
            to are_refused_for_their_version_before_the_function_runs {
                equal(Vec::<(Shape, Answer)>::new())
            }
        }
    }
    expect(connection_lines(shape)) as the_connection_lines_of_a_refusal_of_a_handshake_of_http_1_1 {
        let shape = Shape::of(Handshake::WithVersion("99"));
        to are_close_when_ntex_flagged_the_request_as_an_upgrade { equal(vec!["close".to_owned()]) }
        when the_connection_line_of_the_request_does_not_ask_for_an_upgrade {
            let shape = Shape { connection: ConnectionLine::KeepAlive, ..Shape::of(Handshake::Valid) };
            to are_none { equal(Vec::<String>::new()) }
        }
    }
    expect(answered_for_each(versions)) as a_handshake_by_the_value_of_its_version_line {
        let versions = vec!["13"];
        to switches_protocols_after_the_function_ran { equal(vec![("13", switched())]) }
        when the_value_names_a_draft_version_of_the_protocol {
            let versions = vec!["0", "7", "8"];
            to is_refused_with_the_supported_version_before_the_function_runs {
                equal(vec![
                    ("0", refused_for_its_version()),
                    ("7", refused_for_its_version()),
                    ("8", refused_for_its_version()),
                ])
            }
        }
        when the_value_names_a_reserved_or_unassigned_version {
            let versions = vec!["12", "14", "99"];
            to is_refused_with_the_supported_version_before_the_function_runs {
                equal(vec![
                    ("12", refused_for_its_version()),
                    ("14", refused_for_its_version()),
                    ("99", refused_for_its_version()),
                ])
            }
        }
        when the_value_holds_13_with_other_characters {
            let versions = vec!["013", "13, 8"];
            to is_refused_with_the_supported_version_before_the_function_runs {
                equal(vec![
                    ("013", refused_for_its_version()),
                    ("13, 8", refused_for_its_version()),
                ])
            }
        }
    }
    expect(handed(received)) as a_request_that_a_handler_receives_from_ntex {
        let received = Received::Decoded(Shape::of(Handshake::Valid));
        to carries_the_upgrade_flag_and_a_connection_that_take_io_returns_and_then_withholds {
            equal(Handed { upgrade: true, connection: true, taken: true, connection_after_take_io: false })
        }
        when it_asks_for_an_upgrade_in_its_connection_line_only {
            let received = Received::DecodedWithAConnectionUpgradeLineOnly;
            to carries_a_connection_that_take_io_does_not_return_and_leaves_in_place {
                equal(Handed { upgrade: false, connection: true, taken: false, connection_after_take_io: true })
            }
        }
        when it_does_not_ask_for_an_upgrade {
            let received = Received::DecodedPlain;
            to carries_a_connection_that_take_io_does_not_return_and_leaves_in_place {
                equal(Handed { upgrade: false, connection: true, taken: false, connection_after_take_io: true })
            }
        }
        when the_test_request_builder_built_it_without_a_peer_address {
            let received = Received::Built;
            to carries_the_upgrade_flag_without_a_connection {
                equal(Handed { upgrade: true, connection: false, taken: false, connection_after_take_io: false })
            }
        }
        when the_test_request_builder_built_it_with_a_peer_address {
            let received = Received::BuiltWithAPeerAddress;
            to carries_the_upgrade_flag_and_a_connection_that_take_io_does_not_return_and_leaves_in_place {
                equal(Handed { upgrade: true, connection: true, taken: false, connection_after_take_io: true })
            }
        }
    }
    expect(handed_otherwise(&versions, &connections, expected)) as the_handshakes_that_a_handler_receives_from_ntex_by_version_connection_line_and_declared_body {
        let versions = [Version::Http11];
        let connections = ConnectionLine::ASKING_FOR_AN_UPGRADE;
        let expected = Handed { upgrade: true, connection: true, taken: true, connection_after_take_io: false };
        to carry_the_upgrade_flag_and_a_connection_that_take_io_returns_and_then_withholds {
            equal(Vec::<(Shape, Handed)>::new())
        }
        when the_connection_line_does_not_ask_for_an_upgrade {
            let connections = [ConnectionLine::KeepAlive];
            let expected = Handed { upgrade: false, connection: true, taken: false, connection_after_take_io: true };
            to carry_a_connection_that_take_io_does_not_return_and_leaves_in_place {
                equal(Vec::<(Shape, Handed)>::new())
            }
        }
        when the_request_is_http_1_0 {
            let versions = [Version::Http10];
            let connections = ConnectionLine::ALL;
            let expected = Handed { upgrade: false, connection: true, taken: false, connection_after_take_io: true };
            to carry_a_connection_that_take_io_does_not_return_and_leaves_in_place {
                equal(Vec::<(Shape, Handed)>::new())
            }
        }
    }
}

/// A request that a handler of ntex answers without taking its connection,
/// and how the handler answers it.
#[derive(Clone, Copy, Debug)]
enum Answered {
    /// The call of `support::ws::handshake`, which ntex flags as an upgrade,
    /// answered with `200`.
    Handshake,
    /// The same call, answered with `500`.
    HandshakeWithAnError,
    /// The same call, answered with `200` by a handler that drops the
    /// payload of the request and suspends once before it answers.
    HandshakeAfterTheHandlerDroppedItsPayload,
    /// `GET /` without `connection` and `upgrade` lines, answered with
    /// `200`.
    PlainRequest,
}

/// One suspension of a handler: pending once, after it wakes its task.
#[derive(Default)]
struct Yield(bool);

impl std::future::Future for Yield {
    type Output = ();

    fn poll(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<()> {
        if self.0 {
            std::task::Poll::Ready(())
        } else {
            self.0 = true;
            cx.waker().wake_by_ref();
            std::task::Poll::Pending
        }
    }
}

/// The status of the answer to a second request on the connection whose
/// first request a handler answered as `answered` says, or `None` when the
/// connection ended without it. The second request, `GET /` with
/// `connection: close`, is sent after the first answer is read.
fn the_next_answer(answered: Answered) -> Option<u16> {
    support::runtime::run(move || async move {
        let server = wire::server(async |_: &()| {
            App::new()
                .route(
                    "/error",
                    web::get().to(|| async { web::HttpResponse::InternalServerError().build() }),
                )
                .route(
                    "/dropping",
                    web::get().to(|payload: web::types::Payload| async move {
                        drop(payload);
                        Yield::default().await;
                        web::HttpResponse::Ok().build()
                    }),
                )
                .route(
                    "/{tail}*",
                    web::get().to(|| async { web::HttpResponse::Ok().build() }),
                )
        });
        let first = match answered {
            Answered::Handshake => support::ws::handshake("/"),
            Answered::HandshakeWithAnError => support::ws::handshake("/error"),
            Answered::HandshakeAfterTheHandlerDroppedItsPayload => {
                support::ws::handshake("/dropping")
            }
            Answered::PlainRequest => Call::get("/").header("host", "example.test"),
        };
        let mut peer = TcpPeer::connect(server.addr());
        peer.send(&wire::request(
            &first,
            Version::Http11,
            Framing::ContentLength,
        ))
        .expect("the server takes the first request");
        peer.response(&first);
        let second = Call::get("/")
            .header("host", "example.test")
            .header("connection", "close");
        let sent = peer.send(&wire::request(
            &second,
            Version::Http11,
            Framing::ContentLength,
        ));
        peer.read_to_end(sent).head.map(|head| head.status)
    })
}

lets_expect! {
    expect(the_next_answer(answered)) as a_connection_whose_first_request_a_handler_answered {
        let answered = Answered::Handshake;
        to ends_before_a_next_request_when_ntex_flagged_the_first_as_an_upgrade { equal(None) }
        when the_handler_answers_with_an_error {
            let answered = Answered::HandshakeWithAnError;
            to ends_before_a_next_request_when_ntex_flagged_the_first_as_an_upgrade { equal(None) }
        }
        when the_handler_dropped_the_payload_and_suspended_before_it_answered {
            let answered = Answered::HandshakeAfterTheHandlerDroppedItsPayload;
            to ends_before_a_next_request_when_ntex_flagged_the_first_as_an_upgrade { equal(None) }
        }
        when the_first_request_does_not_ask_for_an_upgrade {
            let answered = Answered::PlainRequest;
            to serves_the_next_request { equal(Some(200)) }
        }
    }
}

/// What the response that a client reads while the runtime settles shows
/// of who answered, after it sent the handshake of `support::ws::handshake` to
/// `path` and nothing more, in memory, to the route of `handle_server_fns`
/// at `/api/{tail}*` with [`EchoName`] registered, or `None` when no whole
/// response arrived. The handshake declares no body, so ntex hands the rest
/// of the connection to the handler as the body of the request.
fn answered_while_settling(path: &'static str) -> Option<crate::tests::Answered> {
    support::runtime::run(move || async move {
        let mut peer =
            MemoryPeer::serve(App::new().route("/api/{tail}*", handle_server_fns())).await;
        let call = support::ws::handshake(path);
        peer.send(&wire::request(
            &call,
            Version::Http11,
            Framing::ContentLength,
        ));
        let written = peer.written_while_settling().await;
        wire::framed(&written, &call).map(|(framed, _)| crate::tests::Answered::of(&framed.head))
    })
}

lets_expect! {
    expect(answered_while_settling(path)) as a_handshake_to_a_path_without_a_websocket_function {
        let path = "/api/does_not_exist";
        to is_answered_400_without_reading_the_connection { equal(Some(crate::tests::Answered::refusal(400))) }
        when the_function_at_the_path_does_not_take_get {
            let path = EchoName::PATH;
            to is_answered_405_without_reading_the_connection { equal(Some(crate::tests::Answered::refused_method("POST"))) }
        }
    }
    // GET, the method of a handshake, is the main scenario of
    // `a_handshake_to_a_websocket_function`; ntex refuses the two lines that
    // ask for WebSocket in another method, and the route refuses the method
    // when one of them is missing.
    expect(answered_in_each_other_method(lines)) as the_lines_of_a_handshake_sent_to_a_websocket_function_in_another_method {
        let lines = UpgradeLines::Both;
        to are_answered_400_of_ntex_before_the_function_runs {
            equal(OTHER_METHODS.map(refused_by_ntex).to_vec())
        }
        when the_connection_line_asks_for_no_upgrade {
            let lines = UpgradeLines::WithoutTheConnection;
            to are_answered_405_that_allows_get_before_the_function_runs {
                equal(OTHER_METHODS.map(refused_allowing_get).to_vec())
            }
        }
        when there_is_no_upgrade_line {
            let lines = UpgradeLines::WithoutTheUpgrade;
            to are_answered_405_that_allows_get_before_the_function_runs {
                equal(OTHER_METHODS.map(refused_allowing_get).to_vec())
            }
        }
    }
    expect(answer_to_a_form_post(lines)) as a_form_post_to_a_function_with_the_lines_that_ask_for_websocket {
        let lines = UpgradeLines::Both;
        to is_answered_400_of_ntex_with_an_empty_body { equal((400, String::new())) }
        when the_connection_line_asks_for_no_upgrade {
            let lines = UpgradeLines::WithoutTheConnection;
            to is_answered_by_the_function { equal((200, "\"Hello, Alice\"".to_owned())) }
        }
        when there_is_no_upgrade_line {
            let lines = UpgradeLines::WithoutTheUpgrade;
            to is_answered_by_the_function { equal((200, "\"Hello, Alice\"".to_owned())) }
        }
    }
}

/// How a client reaches the echo function: over a connection to a test
/// server, or over the in-memory transport of `MemoryPeer`.
#[derive(Clone, Copy, Debug)]
enum Transport {
    Tcp,
    Memory,
}

/// What a client sends after the handshake.
#[derive(Clone, Copy, Debug)]
enum Exchange {
    Nothing,
    AMessage,
    ANormalClose,
}

/// A message of the echo function: the success marker and a JSON string.
const MESSAGE: &[u8] = b"\0\"hello\"";

impl Exchange {
    /// The frames that the client sends and the number of frames it reads
    /// back.
    fn frames(self) -> (Vec<Vec<u8>>, usize) {
        match self {
            Self::Nothing => (vec![], 0),
            Self::AMessage => (vec![client_frame(0x82, MESSAGE)], 1),
            Self::ANormalClose => (vec![client_frame(0x88, &[0x03, 0xe8])], 1),
        }
    }
}

/// What a client of the echo function sees on the wire.
#[derive(Debug, PartialEq)]
struct OnTheWire {
    status: u16,
    /// The header lines of the response head other than `date`, ordered by
    /// name.
    lines: Vec<(String, String)>,
    frames: Vec<Frame>,
}

fn on_the_wire(head: Head, frames: Vec<Frame>) -> OnTheWire {
    let lines = head
        .fields()
        .into_iter()
        .filter(|(name, _)| name != "date")
        .collect();
    OnTheWire {
        status: head.status,
        lines,
        frames,
    }
}

async fn echo_server(config: LeptosServerFnConfig) -> test::TestServer {
    wire::server(move |_: &()| async move {
        App::new()
            .with_config(ntex::web::WebAppConfig::new().set_value(config))
            .route("/api/{tail}*", handle_server_fns())
    })
}

/// Exchanges `exchange` with the echo function, served with `config`, over a
/// connection to a test server, and returns the server, which serves while it
/// lives, and the client.
async fn exchanged_over_tcp(
    config: LeptosServerFnConfig,
    exchange: Exchange,
) -> (test::TestServer, TcpPeer, OnTheWire) {
    let server = echo_server(config).await;
    let call = support::ws::handshake(EchoWebsocket::PATH);
    let mut peer = TcpPeer::connect(server.addr());
    peer.send(&wire::request(
        &call,
        Version::Http11,
        Framing::ContentLength,
    ))
    .expect("the server takes the handshake");
    let head = peer.response(&call).head;
    let (sent, answers) = exchange.frames();
    for frame in sent {
        peer.send(&frame).expect("the server takes the frame");
    }
    let frames = peer.frames(answers);
    (server, peer, on_the_wire(head, frames))
}

fn exchanged(transport: Transport, exchange: Exchange) -> OnTheWire {
    support::runtime::run(move || async move {
        match transport {
            Transport::Tcp => {
                exchanged_over_tcp(LeptosServerFnConfig::new(), exchange)
                    .await
                    .2
            }
            Transport::Memory => {
                let call = support::ws::handshake(EchoWebsocket::PATH);
                let mut peer =
                    MemoryPeer::serve(App::new().route("/api/{tail}*", handle_server_fns())).await;
                peer.send(&wire::request(
                    &call,
                    Version::Http11,
                    Framing::ContentLength,
                ));
                let head = peer.response(&call).await.head;
                let (sent, answers) = exchange.frames();
                for frame in sent {
                    peer.send(&frame);
                }
                on_the_wire(head, peer.frames(answers).await)
            }
        }
    })
}

/// How a connection answers the Close frame of its client, what it carries
/// after that answer, and how it ends.
#[derive(Debug, PartialEq)]
struct AfterTheClose {
    /// The frames that the client read in answer to its Close frame.
    answer: Vec<Frame>,
    /// Every byte that the server wrote after those frames, as received.
    bytes: Vec<u8>,
    end: End,
}

/// How the connection answers, what it carries after the answer, and how it
/// ends, when the client closes the exchange with a normal closure and
/// finishes writing.
fn the_end_after_a_close() -> AfterTheClose {
    support::runtime::run(|| async {
        let (_server, mut peer, on_the_wire) =
            exchanged_over_tcp(LeptosServerFnConfig::new(), Exchange::ANormalClose).await;
        peer.finish_writing();
        let (bytes, end) = peer.read_bytes_to_end();
        AfterTheClose {
            answer: on_the_wire.frames,
            bytes,
            end,
        }
    })
}

/// What a client of the echo function, served with `buffer` as
/// `ws_channel_buffer`, sees on the wire when it sends a message over a
/// connection to a test server, or the message with which the stand failed
/// the run, such as for a connection that ended before the answer.
fn a_message_under_a_channel_buffer(buffer: usize) -> Result<OnTheWire, String> {
    std::panic::catch_unwind(move || {
        support::runtime::run(move || async move {
            let config = LeptosServerFnConfig::new().with_ws_channel_buffer(buffer);
            exchanged_over_tcp(config, Exchange::AMessage).await.2
        })
    })
    .map_err(|payload| match payload.downcast::<String>() {
        Ok(message) => *message,
        Err(_) => "a failure whose payload is not a message".to_owned(),
    })
}

/// What a client sees when the echo function answers the handshake and
/// returns the message of [`Exchange::AMessage`].
fn the_echo_of_a_message() -> Result<OnTheWire, String> {
    Ok(OnTheWire {
        status: 101,
        lines: handshake_lines(),
        frames: vec![Frame {
            fin: true,
            opcode: ws::OpCode::Binary,
            payload: MESSAGE.to_vec(),
        }],
    })
}

fn handshake_lines() -> Vec<(String, String)> {
    vec![
        ("connection".to_owned(), "upgrade".to_owned()),
        (
            "sec-websocket-accept".to_owned(),
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=".to_owned(),
        ),
        ("upgrade".to_owned(), "websocket".to_owned()),
    ]
}

lets_expect! {
    expect(exchanged(transport, exchange)) as the_echo_function_on_the_wire {
        let transport = Transport::Tcp;
        let exchange = Exchange::Nothing;
        to switches_protocols { have(status) equal(101) }
        to answers_with_the_upgrade_lines_and_the_accept_value_of_the_key { have(lines) equal(handshake_lines()) }
        when the_client_sends_a_message {
            let exchange = Exchange::AMessage;
            to receives_it_back_in_one_binary_frame {
                have(frames) equal(vec![Frame { fin: true, opcode: ws::OpCode::Binary, payload: MESSAGE.to_vec() }])
            }
        }
        when the_client_closes_with_a_normal_closure {
            let exchange = Exchange::ANormalClose;
            to receives_a_close_with_the_same_code {
                have(frames) equal(vec![Frame { fin: true, opcode: ws::OpCode::Close, payload: vec![0x03, 0xe8] }])
            }
        }
        when in_memory {
            let transport = Transport::Memory;
            to switches_protocols { have(status) equal(101) }
            to answers_with_the_upgrade_lines_and_the_accept_value_of_the_key { have(lines) equal(handshake_lines()) }
            when the_client_sends_a_message {
                let exchange = Exchange::AMessage;
                to receives_it_back_in_one_binary_frame {
                    have(frames) equal(vec![Frame { fin: true, opcode: ws::OpCode::Binary, payload: MESSAGE.to_vec() }])
                }
            }
            when the_client_closes_with_a_normal_closure {
                let exchange = Exchange::ANormalClose;
                to receives_a_close_with_the_same_code {
                    have(frames) equal(vec![Frame { fin: true, opcode: ws::OpCode::Close, payload: vec![0x03, 0xe8] }])
                }
            }
        }
    }
    expect(the_end_after_a_close()) as a_connection_whose_client_closed_the_exchange {
        to carries_nothing_after_the_close_of_the_server_and_is_ended_in_order {
            equal(AfterTheClose {
                answer: vec![Frame { fin: true, opcode: ws::OpCode::Close, payload: vec![0x03, 0xe8] }],
                bytes: Vec::new(),
                end: End::Eof,
            })
        }
    }
    expect(a_message_under_a_channel_buffer(buffer)) as the_echo_function_under_a_configured_channel_buffer {
        let buffer = crate::DEFAULT_WS_CHANNEL_BUFFER;
        to answers_the_handshake_and_returns_the_message { equal(the_echo_of_a_message()) }
        when the_buffer_is_zero {
            let buffer = 0;
            to answers_the_handshake_and_returns_the_message { equal(the_echo_of_a_message()) }
        }
        when the_buffer_is_the_largest_that_a_futures_channel_accepts {
            let buffer = (usize::MAX >> 2) - 1;
            to answers_the_handshake_and_returns_the_message { equal(the_echo_of_a_message()) }
        }
        when the_buffer_is_one_more_than_a_futures_channel_accepts {
            let buffer = usize::MAX >> 2;
            to answers_the_handshake_and_returns_the_message { equal(the_echo_of_a_message()) }
        }
        when the_buffer_is_the_largest_usize {
            let buffer = usize::MAX;
            to answers_the_handshake_and_returns_the_message { equal(the_echo_of_a_message()) }
        }
    }
}

#[derive(Debug, PartialEq)]
enum FrameObservation {
    Binary(Vec<u8>),
    Pong(Vec<u8>),
    Close(Option<u16>),
    Eof,
    Other(String),
}

fn observe(frame: ws::Frame) -> FrameObservation {
    match frame {
        ws::Frame::Binary(bytes) => FrameObservation::Binary(bytes.to_vec()),
        ws::Frame::Pong(bytes) => FrameObservation::Pong(bytes.to_vec()),
        ws::Frame::Close(reason) => FrameObservation::Close(reason.map(|r| r.code.into())),
        other => FrameObservation::Other(format!("{other:?}")),
    }
}

async fn echo_upgrade(req: web::HttpRequest, payload: web::types::Payload) -> web::HttpResponse {
    let req = NtexRequest::from((req, payload.into_inner()));
    let (mut input, mut output, response) = <NtexRequest as server_fn::request::Req<
        ServerFnError,
        ServerFnError,
        ServerFnError,
    >>::try_into_websocket(req)
    .await
    .unwrap();
    ntex::rt::spawn(async move {
        while let Some(Ok(bytes)) = input.next().await {
            if output.send(bytes).await.is_err() {
                break;
            }
        }
    });
    response.take()
}

async fn frame_exchange(frames: Vec<u8>) -> FrameObservation {
    let server = wire::server(async |_: &()| App::new().route("/ws", web::get().to(echo_upgrade)));
    exchange_with(server, frames).await
}

async fn frame_exchange_under(frames: Vec<u8>, limit: usize) -> FrameObservation {
    let server = wire::server(move |_: &()| async move {
        App::new()
            .with_config(
                ntex::web::WebAppConfig::new()
                    .set_value(LeptosServerFnConfig::new().with_payload_limit(limit)),
            )
            .route("/ws", web::get().to(echo_upgrade))
    });
    exchange_with(server, frames).await
}

async fn exchange_with(server: test::TestServer, frames: Vec<u8>) -> FrameObservation {
    let connection = server.ws_at("/ws").await.unwrap();
    let (io, codec, _) = connection.into_inner();
    io.encode_slice(&frames).unwrap();
    io.flush(true).await.unwrap();
    let received =
        support::runtime::within("the answer of the server to the frames", io.recv(&codec))
            .await
            .expect("decoded response");
    io.terminate();
    received.map(observe).unwrap_or(FrameObservation::Eof)
}

fn frame(first: u8, payload: &[u8]) -> Vec<u8> {
    assert!(payload.len() <= 125, "short-frame fixture");
    let mut bytes = vec![first, 0x80 | payload.len() as u8, 0, 0, 0, 0];
    bytes.extend_from_slice(payload);
    bytes
}
fn joined(first: Vec<u8>, second: Vec<u8>) -> Vec<u8> {
    [first, second].concat()
}
fn close(code: u16) -> FrameObservation {
    FrameObservation::Close(Some(code))
}
/// A fragmented message that opens with the frame `opening` of three
/// bytes, followed by the frame `interrupting` of `length` bytes.
fn interrupted(opening: u8, interrupting: u8, length: usize) -> Vec<u8> {
    joined(
        client_frame(opening, b"hel"),
        client_frame(interrupting, &vec![b'x'; length]),
    )
}

lets_expect! {
    expect(support::runtime::run(move || frame_exchange(bytes))) as complete_frame_contract {
        let bytes = frame(0x82, "hello".as_bytes());
        to echo_binary { equal(FrameObservation::Binary("hello".as_bytes().to_vec())) }
        when reserved_bit_is_set { let bytes = frame(0xc2, "hello".as_bytes()); to close_protocol_error { equal(close(1002)) } }
        when client_mask_is_missing { let bytes = vec![0x82, 0]; to close_protocol_error { equal(close(1002)) } }
        when opcode_is_unknown { let bytes = frame(0x83, &[]); to close_protocol_error { equal(close(1002)) } }
        when length_is_not_minimal { let bytes = vec![0x82, 0xfe, 0, 0, 0, 0, 0, 0]; to close_protocol_error { equal(close(1002)) } }
    }
    expect(support::runtime::run(move || frame_exchange(bytes))) as control_frame_contract {
        let bytes = frame(0x89, "ping".as_bytes());
        to preserve_pong_payload { equal(FrameObservation::Pong("ping".as_bytes().to_vec())) }
        when ping_is_fragmented { let bytes = frame(0x09, "ping".as_bytes()); to close_protocol_error { equal(close(1002)) } }
        when control_is_close {
            let bytes = frame(0x88, &[3, 232]);
            to echo_normal_close { equal(close(1000)) }
            when code_is_incomplete { let bytes = frame(0x88, &[3]); to close_protocol_error { equal(close(1002)) } }
            when code_is_local_only { let bytes = frame(0x88, &[3, 238]); to close_protocol_error { equal(close(1002)) } }
            when description_is_invalid_utf8 { let bytes = frame(0x88, &[3, 232, 255]); to close_invalid_payload { equal(close(1007)) } }
        }
    }
    expect(support::runtime::run(move || frame_exchange_under(client_frame(opcode, &[b'x'; 126]), limit))) as a_control_frame_longer_than_125_bytes {
        let limit = 16;
        let opcode = 0x89;
        to close_protocol_error { equal(close(1002)) }
        when it_is_a_pong { let opcode = 0x8a; to close_protocol_error { equal(close(1002)) } }
        when it_is_a_close { let opcode = 0x88; to close_protocol_error { equal(close(1002)) } }
        when the_limit_exceeds_125_bytes {
            let limit = 256;
            to close_protocol_error { equal(close(1002)) }
            when it_is_a_pong { let opcode = 0x8a; to close_protocol_error { equal(close(1002)) } }
            when it_is_a_close { let opcode = 0x88; to close_protocol_error { equal(close(1002)) } }
        }
    }
    expect(support::runtime::run(move || frame_exchange_under(client_frame(0x89, &[b'x'; 125]), 16))) as a_ping_of_125_bytes_under_a_limit_below_125_bytes {
        to preserve_pong_payload { equal(FrameObservation::Pong(vec![b'x'; 125])) }
    }
    expect(support::runtime::run(move || frame_exchange(bytes))) as fragment_transition_contract {
        let bytes = joined(frame(0x02, "hel".as_bytes()), frame(0x80, "lo".as_bytes()));
        to echo_reassembled_binary { equal(FrameObservation::Binary("hello".as_bytes().to_vec())) }
        when data_interrupts_the_fragment { let bytes = joined(frame(0x02, "hel".as_bytes()), frame(0x82, "lo".as_bytes())); to close_protocol_error { equal(close(1002)) } }
        when final_has_no_opening_fragment { let bytes = frame(0x80, "lo".as_bytes()); to close_protocol_error { equal(close(1002)) } }
    }
    expect(support::runtime::run(move || frame_exchange_under(interrupted(opening, interrupting, length), limit))) as a_fragmented_message_interrupted_by_a_data_frame {
        let limit = 16;
        let opening = 0x02;
        let interrupting = 0x82;
        let length = 2;
        to close_protocol_error { equal(close(1002)) }
        when the_frame_exceeds_the_limit { let length = 64; to close_protocol_error { equal(close(1002)) } }
        when the_frame_exceeds_125_bytes { let length = 200; to close_message_too_big { equal(close(1009)) } }
        when the_frame_is_text {
            let interrupting = 0x81;
            to close_protocol_error { equal(close(1002)) }
            when the_frame_exceeds_the_limit { let length = 64; to close_protocol_error { equal(close(1002)) } }
            when the_frame_exceeds_125_bytes { let length = 200; to close_message_too_big { equal(close(1009)) } }
        }
        when the_frame_opens_another_message {
            let interrupting = 0x02;
            to close_protocol_error { equal(close(1002)) }
            when the_frame_exceeds_the_limit { let length = 64; to close_protocol_error { equal(close(1002)) } }
            when the_frame_exceeds_125_bytes { let length = 200; to close_message_too_big { equal(close(1009)) } }
        }
        when the_frame_opens_another_text_message {
            let interrupting = 0x01;
            to close_protocol_error { equal(close(1002)) }
            when the_frame_exceeds_the_limit { let length = 64; to close_protocol_error { equal(close(1002)) } }
            when the_frame_exceeds_125_bytes { let length = 200; to close_message_too_big { equal(close(1009)) } }
        }
        when the_limit_exceeds_125_bytes {
            let limit = 256;
            let length = 200;
            to close_protocol_error { equal(close(1002)) }
            when the_frame_exceeds_the_limit { let length = 300; to close_message_too_big { equal(close(1009)) } }
            when the_frame_is_text {
                let interrupting = 0x81;
                to close_protocol_error { equal(close(1002)) }
                when the_frame_exceeds_the_limit { let length = 300; to close_message_too_big { equal(close(1009)) } }
            }
            when the_frame_opens_another_message {
                let interrupting = 0x02;
                to close_protocol_error { equal(close(1002)) }
                when the_frame_exceeds_the_limit { let length = 300; to close_message_too_big { equal(close(1009)) } }
            }
            when the_frame_opens_another_text_message {
                let interrupting = 0x01;
                to close_protocol_error { equal(close(1002)) }
                when the_frame_exceeds_the_limit { let length = 300; to close_message_too_big { equal(close(1009)) } }
            }
        }
        when the_message_is_text {
            let opening = 0x01;
            to close_protocol_error { equal(close(1002)) }
            when the_frame_exceeds_the_limit { let length = 64; to close_protocol_error { equal(close(1002)) } }
            when the_frame_exceeds_125_bytes { let length = 200; to close_message_too_big { equal(close(1009)) } }
            when the_frame_is_text {
                let interrupting = 0x81;
                to close_protocol_error { equal(close(1002)) }
                when the_frame_exceeds_the_limit { let length = 64; to close_protocol_error { equal(close(1002)) } }
                when the_frame_exceeds_125_bytes { let length = 200; to close_message_too_big { equal(close(1009)) } }
            }
            when the_frame_opens_another_message {
                let interrupting = 0x02;
                to close_protocol_error { equal(close(1002)) }
                when the_frame_exceeds_the_limit { let length = 64; to close_protocol_error { equal(close(1002)) } }
                when the_frame_exceeds_125_bytes { let length = 200; to close_message_too_big { equal(close(1009)) } }
            }
            when the_frame_opens_another_text_message {
                let interrupting = 0x01;
                to close_protocol_error { equal(close(1002)) }
                when the_frame_exceeds_the_limit { let length = 64; to close_protocol_error { equal(close(1002)) } }
                when the_frame_exceeds_125_bytes { let length = 200; to close_message_too_big { equal(close(1009)) } }
            }
            when the_limit_exceeds_125_bytes {
                let limit = 256;
                let length = 200;
                to close_protocol_error { equal(close(1002)) }
                when the_frame_exceeds_the_limit { let length = 300; to close_message_too_big { equal(close(1009)) } }
                when the_frame_is_text {
                    let interrupting = 0x81;
                    to close_protocol_error { equal(close(1002)) }
                    when the_frame_exceeds_the_limit { let length = 300; to close_message_too_big { equal(close(1009)) } }
                }
                when the_frame_opens_another_message {
                    let interrupting = 0x02;
                    to close_protocol_error { equal(close(1002)) }
                    when the_frame_exceeds_the_limit { let length = 300; to close_message_too_big { equal(close(1009)) } }
                }
                when the_frame_opens_another_text_message {
                    let interrupting = 0x01;
                    to close_protocol_error { equal(close(1002)) }
                    when the_frame_exceeds_the_limit { let length = 300; to close_message_too_big { equal(close(1009)) } }
                }
            }
        }
    }
}

async fn large_message(size: usize) -> FrameObservation {
    let server = wire::server(async |_: &()| {
        App::new()
            .with_config(
                ntex::web::WebAppConfig::new()
                    .set_value(LeptosServerFnConfig::new().with_payload_limit(131072)),
            )
            .route("/ws", web::get().to(echo_upgrade))
    });
    let client = ws::WsClient::new(
        server.url("/ws"),
        ntex::SharedCfg::new("message-limit-spec").add(
            ws::WsClientConfig::new()
                .set_address(server.addr())
                .set_max_frame_size(262144),
        ),
    );
    let connection = client.connect().await.unwrap().seal();
    let sink = connection.sink();
    let receiver = connection.receiver();
    sink.send(ws::Message::Binary(vec![65; size].into()))
        .await
        .unwrap();
    let response =
        support::runtime::within("the answer of the server to the message", receiver.recv()).await;
    sink.io().terminate();
    match response {
        Some(Ok(frame)) => observe(frame),
        None => FrameObservation::Eof,
        Some(Err(error)) => FrameObservation::Other(format!("{error:?}")),
    }
}

lets_expect! {
    expect(support::runtime::run(move || large_message(size))) as configured_frame_size {
        let size = 16;
        to preserve_payload { equal(FrameObservation::Binary(vec![65; 16])) }
        when size_exceeds_old_codec_default { let size = 65537; to preserve_payload { equal(FrameObservation::Binary(vec![65; 65537])) } }
        when size_equals_configured_limit { let size = 131072; to preserve_payload { equal(FrameObservation::Binary(vec![65; 131072])) } }
        when size_exceeds_configured_limit { let size = 131073; to close_message_too_big { equal(close(1009)) } }
    }
}

#[leptos::server(name = MirrorResponse, prefix = "/response-contract", endpoint = "mirror", input = server_fn::codec::StreamingText, output = server_fn::codec::StreamingText, server = crate::NtexServerFnBackend)]
async fn mirror_response(
    input: server_fn::codec::TextStream,
) -> Result<server_fn::codec::TextStream, ServerFnError> {
    Ok(input)
}

// A complete chunked request avoids Content-Length preflight. The draining
// function consumes it before returning; MirrorResponse consumes it only when
// ntex polls the already returned response body.
#[derive(Debug)]
struct InputResponseObservation {
    status_lines: usize,
    status: Option<u16>,
    body: String,
    complete: bool,
}

async fn input_response(path: &'static str, input: &'static str) -> InputResponseObservation {
    let server = wire::server(async |_: &()| {
        App::new()
            .with_config(
                ntex::web::WebAppConfig::new()
                    .set_value(LeptosServerFnConfig::new().with_payload_limit(4)),
            )
            .route("/api/{tail}*", handle_server_fns())
            .route("/response-contract/{tail}*", handle_server_fns())
    });
    let call = Call::post(path)
        .header("host", "localhost")
        .header("content-type", "text/plain")
        .header("connection", "close")
        .body([input]);
    let mut peer = TcpPeer::connect(server.addr());
    let sent = peer.send(&wire::request(&call, Version::Http11, Framing::Chunked));
    let ended = peer.read_to_end(sent);
    InputResponseObservation {
        status_lines: ended.status_lines,
        status: ended.head.as_ref().map(|head| head.status),
        complete: whole(&ended, &call),
        body: String::from_utf8(ended.after_head).unwrap(),
    }
}

/// Whether `ended` carried one response to `call` and its whole body, with no
/// byte after it.
fn whole(ended: &wire::Ended, call: &Call) -> bool {
    let Some(head) = &ended.head else {
        return false;
    };
    match wire::delimiter(head, call.method) {
        Ok(Delimiter::Length(length)) => ended.after_head.len() == length,
        Ok(Delimiter::Chunked) => wire::dechunked(&ended.after_head, &ended.after_head)
            .is_some_and(|(_, taken)| taken == ended.after_head.len()),
        Ok(other) => panic!(
            "the fixture reads a response whose body a length or chunked coding delimits; revisit it for {other:?}"
        ),
        Err(what) => panic!(
            "the fixture reads a response whose body a length or chunked coding delimits; revisit it for {what}"
        ),
    }
}

fn terminate_without_replacing_response(actual: &InputResponseObservation) -> AssertionResult {
    // ntex may not flush even the original headers before an immediately ready
    // first body error terminates HTTP/1. If headers did reach the client, they
    // must still describe the original 200; neither case may forward input or
    // publish a successful chunk terminator.
    let expected_status_lines = usize::from(actual.status.is_some());
    if matches!(actual.status, None | Some(200))
        && actual.status_lines == expected_status_lines
        && actual.body.is_empty()
        && !actual.complete
    {
        Ok(())
    } else {
        Err(AssertionError::new(vec![format!(
            "expected EOF or a reset with no response or only the original 200 headers, got {actual:?}"
        )]))
    }
}

lets_expect! {
    expect(support::runtime::run(move || input_response(DrainStreamingInput::PATH, input))) as streaming_input_before_response {
        let input = "abcd";
        to returns_the_complete_success_response {
            have(status_lines) equal(1),
            have(complete) equal(true),
            have(status) equal(Some(200)),
            have(body) equal("4".to_owned()),
        }
        when input_exceeds_limit {
            let input = "abcde";
            to returns_the_complete_payload_too_large_response {
                have(status_lines) equal(1),
                have(complete) equal(true),
                have(status) equal(Some(413)),
                have(body) equal("payload exceeds limit of 4 bytes".to_owned()),
            }
        }
    }
    expect(support::runtime::run(move || input_response(MirrorResponse::PATH, input))) as streaming_input_in_first_response_poll {
        let input = "abcd";
        to returns_the_complete_success_response {
            have(status_lines) equal(1),
            have(complete) equal(true),
            have(status) equal(Some(200)),
            have(body) equal("4\r\nabcd\r\n0\r\n\r\n".to_owned()),
        }
        when input_exceeds_limit {
            let input = "abcde";
            to terminates_the_stream_without_replacing_the_response {
                terminate_without_replacing_response
            }
        }
    }
}

#[derive(Debug, PartialEq)]
struct ResponseObservation {
    status_lines: usize,
    original_status: bool,
    first_chunk: bool,
    successful_end: bool,
}

async fn streamed_response(overflows: bool) -> ResponseObservation {
    let server = wire::server(async |_: &()| {
        App::new()
            .with_config(
                ntex::web::WebAppConfig::new()
                    .set_value(LeptosServerFnConfig::new().with_payload_limit(4)),
            )
            .route("/response-contract/{tail}*", handle_server_fns())
    });
    let headed = Call::post(MirrorResponse::PATH)
        .header("host", "localhost")
        .header("content-type", "text/plain")
        .header("connection", "close");
    let call = headed.clone().body(if overflows {
        vec!["abcd", "efgh"]
    } else {
        vec!["abcd"]
    });
    let request = wire::request(&call, Version::Http11, Framing::Chunked);
    let first = wire::request(&headed.body(["abcd"]), Version::Http11, Framing::Chunked);
    let start = &first[..first.len() - b"0\r\n\r\n".len()];
    assert!(
        request.starts_with(start),
        "the request begins with its head and its first chunk"
    );
    let mut peer = TcpPeer::connect(server.addr());
    peer.send(start)
        .expect("the server takes the head and the first chunk");
    let first_chunk = peer.first_chunk(&call);
    let sent = peer.send(&request[start.len()..]);
    let ended = peer.read_to_end(sent);
    ResponseObservation {
        status_lines: ended.status_lines,
        original_status: ended
            .head
            .as_ref()
            .is_some_and(|head| head.status == StatusCode::OK.as_u16()),
        first_chunk: first_chunk == b"abcd",
        successful_end: whole(&ended, &call),
    }
}

lets_expect! {
    expect(support::runtime::run(move || streamed_response(overflows))) as response_stream_contract {
        let overflows = false;
        to complete_the_original_response { equal(ResponseObservation { status_lines: 1, original_status: true, first_chunk: true, successful_end: true }) }
        when input_fails_after_wire_commit {
            let overflows = true;
            to abort_the_original_response { equal(ResponseObservation { status_lines: 1, original_status: true, first_chunk: true, successful_end: false }) }
        }
    }
}

/// The chunks of the streamed body that the middleware of
/// [`WholeStreamToHttp10`] answers with.
const WHOLE_STREAM_CHUNKS: [&str; 2] = ["whole ", "body"];

/// A streamed `200` of [`WHOLE_STREAM_CHUNKS`].
fn answer_with_a_whole_stream() -> MwRes {
    MwRes::from(web::HttpResponse::Ok().streaming(
        futures::stream::iter(WHOLE_STREAM_CHUNKS.map(|chunk| {
            Ok::<_, std::io::Error>(ntex::util::Bytes::from_static(chunk.as_bytes()))
        })),
    ))
}

/// A streamed `200` whose body yields a chunk and then an error.
fn answer_with_a_failing_stream() -> MwRes {
    MwRes::from(web::HttpResponse::Ok().streaming(futures::stream::iter([
        Ok(ntex::util::Bytes::from_static(b"cut ")),
        Err(std::io::Error::other("the body fails")),
    ])))
}

#[server(
    name = WholeStreamToHttp10,
    prefix = "/response-contract",
    endpoint = "whole_stream_to_http_10",
    server = crate::NtexServerFnBackend
)]
#[middleware(ShortCircuitLayer(answer_with_a_whole_stream))]
async fn whole_stream_to_http_10() -> Result<String, ServerFnError> {
    Ok("unreachable: the middleware answers before the function runs".into())
}

#[server(
    name = FailingStreamToHttp10,
    prefix = "/response-contract",
    endpoint = "failing_stream_to_http_10",
    server = crate::NtexServerFnBackend
)]
#[middleware(ShortCircuitLayer(answer_with_a_failing_stream))]
async fn failing_stream_to_http_10() -> Result<String, ServerFnError> {
    Ok("unreachable: the middleware answers before the function runs".into())
}

/// What a client of HTTP/1.0 reads over TCP of the response to a POST of
/// `path` without a body.
#[derive(Debug)]
struct StreamedToHttp10 {
    end: End,
    /// Every byte after the first response head.
    body: String,
    status_lines: usize,
}

/// [`StreamedToHttp10`] for the server function at `path`.
async fn streamed_to_http_10(path: &'static str) -> StreamedToHttp10 {
    let server = wire::server(async |_: &()| {
        App::new().route("/response-contract/{tail}*", handle_server_fns())
    });
    let call = Call::post(path)
        .header("host", "localhost")
        .header("content-type", "application/x-www-form-urlencoded")
        .body([""]);
    let mut peer = TcpPeer::connect(server.addr());
    let sent = peer.send(&wire::request(
        &call,
        Version::Http10,
        Framing::ContentLength,
    ));
    let ended = peer.read_to_end(sent);
    StreamedToHttp10 {
        end: ended.end,
        body: String::from_utf8_lossy(&ended.after_head).into_owned(),
        status_lines: ended.status_lines,
    }
}

lets_expect! {
    expect(support::runtime::run(move || streamed_to_http_10(path))) as a_streamed_response_to_http_10_over_tcp {
        let path = WholeStreamToHttp10::PATH;
        to ends_its_body_with_an_orderly_close {
            have(end) equal(End::Eof),
            have(status_lines) equal(1),
            have(body) equal("whole body".to_owned()),
        }
        when its_body_fails {
            let path = FailingStreamToHttp10::PATH;
            // ntex may not flush even the head before the error ends the
            // connection, so the bytes before the reset are not set.
            to is_aborted_by_the_server { have(end) equal(End::Reset) }
        }
    }
}

/// The length of the body of the call of [`refused_with_a_body`]: far more
/// than the 64 KiB at most that ntex-net 4.15.2 reads from a socket and drops
/// before it closes it. On Linux, a route that answers without taking this
/// body leaves the write of the client unfinished or the connection reset.
const BODY: usize = 64 * 1024 * 1024;

/// What a client that wrote a whole call with a body of [`BODY`] bytes
/// before it read reads over TCP until the end of the connection.
#[derive(Debug)]
struct RefusedWithABody {
    write_stopped_at: Option<usize>,
    status: Option<u16>,
    /// The values of the `allow` lines of the head, in order.
    allow: Vec<String>,
    status_lines: usize,
    complete: bool,
    /// Every byte after the first response head.
    body: String,
    end: End,
}

/// [`RefusedWithABody`] for a call of `method` to `path`, with a body of
/// [`BODY`] bytes and `connection: close`, to an application whose one
/// route is that of `handle_server_fns` at `/api/{tail}*`, with [`EchoName`]
/// registered and a payload limit of `limit`.
async fn refused_with_a_body(
    method: &'static str,
    path: &'static str,
    limit: usize,
) -> RefusedWithABody {
    let server = wire::server(move |_: &()| async move {
        App::new()
            .with_config(
                ntex::web::WebAppConfig::new()
                    .set_value(LeptosServerFnConfig::new().with_payload_limit(limit)),
            )
            .route("/api/{tail}*", handle_server_fns())
    });
    let call = Call {
        method,
        ..Call::post(path)
    }
    .header("host", "localhost")
    .header("content-type", "application/x-www-form-urlencoded")
    .header("connection", "close")
    .body([vec![b'a'; BODY]]);
    let mut peer = TcpPeer::connect(server.addr());
    let sent = peer.send(&wire::request(
        &call,
        Version::Http11,
        Framing::ContentLength,
    ));
    let ended = peer.read_to_end(sent);
    RefusedWithABody {
        write_stopped_at: ended.write_stopped_at,
        status: ended.head.as_ref().map(|head| head.status),
        allow: ended.head.as_ref().map_or_else(Vec::new, |head| {
            head.values("allow")
                .into_iter()
                .map(|value| String::from_utf8_lossy(value).into_owned())
                .collect()
        }),
        status_lines: ended.status_lines,
        complete: whole(&ended, &call),
        body: String::from_utf8_lossy(&ended.after_head).into_owned(),
        end: ended.end,
    }
}

lets_expect! {
    // A refusal of a call that no function takes, for the HTTP client that
    // writes its whole body before it reads: the client writes the body to
    // its end and reads the whole refusal before the connection ends in order.
    expect(support::runtime::run(move || refused_with_a_body(method, path, limit))) as a_refused_call_whose_client_writes_its_whole_body_before_it_reads_over_tcp {
        let method = "POST";
        let path = "/api/does_not_exist";
        let limit = 2 * BODY;
        to is_answered_whole_and_ended_in_order_after_the_body_was_taken {
            have(write_stopped_at) equal(None),
            have(status) equal(Some(400)),
            have(status_lines) equal(1),
            have(complete) equal(true),
            have(body) equal(super::server_fn_http::MISSING_DIAGNOSTIC.to_owned()),
            have(end) equal(End::Eof),
        }
        when the_body_is_exactly_the_limit {
            let limit = BODY;
            to is_answered_whole_and_ended_in_order_after_the_body_was_taken {
                have(write_stopped_at) equal(None),
                have(status) equal(Some(400)),
                have(status_lines) equal(1),
                have(complete) equal(true),
                have(body) equal(super::server_fn_http::MISSING_DIAGNOSTIC.to_owned()),
                have(end) equal(End::Eof),
            }
        }
        when the_function_at_the_path_takes_another_method {
            let method = "GET";
            let path = EchoName::PATH;
            to is_answered_405_whole_and_ended_in_order_after_the_body_was_taken {
                have(write_stopped_at) equal(None),
                have(status) equal(Some(405)),
                have(allow) equal(vec!["POST".to_owned()]),
                have(status_lines) equal(1),
                have(complete) equal(true),
                have(end) equal(End::Eof),
            }
        }
        // A body beyond the limit, declared or taken, is not opened: how the
        // connection ends while the client still writes what the route does
        // not take is up to ntex and the kernel. The upgrade flag is not
        // opened: the route does not read the body under it.
    }
}
