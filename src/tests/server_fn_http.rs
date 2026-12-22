use super::*;
use crate::server_fn::{request::NtexRequest, response::NtexServerResponse};
use crate::tests::support::h2::{H2Peer, StreamEnd};
use crate::tests::support::http::{
    Call, Snapshot, Taken, contain, have_body, have_header, have_header_lines, have_header_members,
    have_status, omit,
};
use crate::tests::support::wire;
use crate::{handle_server_fns, register_explicit, register_leptos_routes};
use lets_expect::*;
use ntex::http::{Method, StatusCode, header};
use ntex::web::{App as NtexApp, test};
use server_fn::{ServerFn, redirect::REDIRECT_HEADER};

#[server(name = EchoNameGet, prefix = "/api", endpoint = "echo_name_get", input = server_fn::codec::GetUrl, server = crate::NtexServerFnBackend)]
async fn echo_name_get(name: String) -> Result<String, ServerFnError> {
    Ok(format!("Hello, {name}"))
}

// A server-function middleware that appends its name to the `x-layer` field
// of the response once the service it wraps has answered, so the field lists
// the layers from the innermost outwards.
struct Mark(&'static str);
struct Marked {
    name: &'static str,
    inner: server_fn::middleware::BoxedService<NtexRequest, NtexServerResponse>,
}

impl server_fn::middleware::Service<NtexRequest, NtexServerResponse> for Marked {
    fn run(
        &mut self,
        req: NtexRequest,
        _ser: fn(server_fn::error::ServerFnErrorErr) -> bytes::Bytes,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = NtexServerResponse> + Send>> {
        let name = self.name;
        let answer = self.inner.run(req);
        Box::pin(async move {
            let mut response = answer.await;
            response.with_mut(|native| {
                native.headers_mut().append(
                    header::HeaderName::from_static("x-layer"),
                    header::HeaderValue::from_static(name),
                )
            });
            response
        })
    }
}

impl server_fn::middleware::Layer<NtexRequest, NtexServerResponse> for Mark {
    fn layer(
        &self,
        inner: server_fn::middleware::BoxedService<NtexRequest, NtexServerResponse>,
    ) -> server_fn::middleware::BoxedService<NtexRequest, NtexServerResponse> {
        server_fn::middleware::BoxedService::new(
            inner.ser,
            Marked {
                name: self.0,
                inner,
            },
        )
    }
}

#[server(name = NoLayers, prefix = "/api", endpoint = "no_layers", server = crate::NtexServerFnBackend)]
async fn no_layers() -> Result<String, ServerFnError> {
    Ok("ran".into())
}

#[server(name = OneLayer, prefix = "/api", endpoint = "one_layer", server = crate::NtexServerFnBackend)]
#[middleware(Mark("first"))]
async fn one_layer() -> Result<String, ServerFnError> {
    Ok("ran".into())
}

#[server(name = TwoLayers, prefix = "/api", endpoint = "two_layers", server = crate::NtexServerFnBackend)]
#[middleware(Mark("first"))]
#[middleware(Mark("second"))]
async fn two_layers() -> Result<String, ServerFnError> {
    Ok("ran".into())
}

// Two functions at one path with two methods. Only the specifications of a
// path of two functions call them.
#[server(name = TwoMethodsGet, prefix = "/api", endpoint = "two_methods", input = server_fn::codec::GetUrl, server = crate::NtexServerFnBackend)]
async fn two_methods_get() -> Result<String, ServerFnError> {
    Ok("get".into())
}

#[server(name = TwoMethodsPost, prefix = "/api", endpoint = "two_methods", server = crate::NtexServerFnBackend)]
async fn two_methods_post() -> Result<String, ServerFnError> {
    Ok("post".into())
}

thread_local! {
    /// The runs, on this thread, of the middleware factory of [`Counted`].
    static FACTORY_RUNS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The middleware factory of [`Counted`]: counts its run in [`FACTORY_RUNS`].
fn counted_factory() -> Mark {
    FACTORY_RUNS.with(|runs| runs.set(runs.get() + 1));
    Mark("counted")
}

/// The runs of the middleware factory of [`Counted`] on this thread so far.
fn factory_runs() -> usize {
    FACTORY_RUNS.with(std::cell::Cell::get)
}

#[server(name = Counted, prefix = "/api", endpoint = "counted", server = crate::NtexServerFnBackend)]
#[middleware(counted_factory())]
async fn counted() -> Result<String, ServerFnError> {
    Ok("ran".into())
}

thread_local! {
    /// The runs, on this thread, of the `#[middleware]` expression of
    /// [`Watched`], of the `layer` of its middleware and of its body.
    static WATCHED_RUNS: std::cell::Cell<WatchedRuns> = const {
        std::cell::Cell::new(WatchedRuns {
            expression: 0,
            layer: 0,
            body: 0,
        })
    };
}

/// The runs of the parts of [`Watched`].
#[derive(Clone, Copy, Debug, PartialEq)]
struct WatchedRuns {
    /// The runs of the `#[middleware]` expression of [`Watched`].
    expression: usize,
    /// The runs of the `layer` of its middleware.
    layer: usize,
    /// The runs of its body.
    body: usize,
}

impl WatchedRuns {
    /// The runs counted since `before`.
    fn since(self, before: Self) -> Self {
        Self {
            expression: self.expression - before.expression,
            layer: self.layer - before.layer,
            body: self.body - before.body,
        }
    }
}

/// Adds `runs` to [`WATCHED_RUNS`].
fn count_watched(runs: WatchedRuns) {
    WATCHED_RUNS.with(|cell| {
        let counted = cell.get();
        cell.set(WatchedRuns {
            expression: counted.expression + runs.expression,
            layer: counted.layer + runs.layer,
            body: counted.body + runs.body,
        });
    });
}

/// The middleware of [`Watched`]: its `layer` counts its run and returns the
/// service that it wraps.
struct Watch;

impl server_fn::middleware::Layer<NtexRequest, NtexServerResponse> for Watch {
    fn layer(
        &self,
        inner: server_fn::middleware::BoxedService<NtexRequest, NtexServerResponse>,
    ) -> server_fn::middleware::BoxedService<NtexRequest, NtexServerResponse> {
        count_watched(WatchedRuns {
            expression: 0,
            layer: 1,
            body: 0,
        });
        inner
    }
}

/// The `#[middleware]` expression of [`Watched`]: counts its run.
fn watch() -> Watch {
    count_watched(WatchedRuns {
        expression: 1,
        layer: 0,
        body: 0,
    });
    Watch
}

// A function that counts its runs and the runs of its middleware in
// [`WATCHED_RUNS`] and answers the length of `name`. Only the specifications
// of the declared length of a call call it.
#[server(name = Watched, prefix = "/api", endpoint = "watched", server = crate::NtexServerFnBackend)]
#[middleware(watch())]
async fn watched(name: String) -> Result<usize, ServerFnError> {
    count_watched(WatchedRuns {
        expression: 0,
        layer: 0,
        body: 1,
    });
    Ok(name.len())
}

thread_local! {
    /// The runs, on this thread, of [`CountedGet`].
    static GET_RUNS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The runs of [`CountedGet`] on this thread so far.
fn get_runs() -> usize {
    GET_RUNS.with(std::cell::Cell::get)
}

// The only function at its path, of `GET`, which counts its runs in
// [`GET_RUNS`]. Only the specifications of the methods of its path call it.
#[server(name = CountedGet, prefix = "/api", endpoint = "counted_get", input = server_fn::codec::GetUrl, server = crate::NtexServerFnBackend)]
async fn counted_get() -> Result<String, ServerFnError> {
    GET_RUNS.with(|runs| runs.set(runs.get() + 1));
    Ok("ran".into())
}

// A function at a path and method that [`Replacement`] also takes. No other
// specification calls it.
#[server(name = Replaceable, prefix = "/api", endpoint = "replaceable", server = crate::NtexServerFnBackend)]
async fn replaceable() -> Result<String, ServerFnError> {
    Ok("registered first".into())
}

/// A server function at the path and method of [`Replaceable`]. The
/// `#[server]` macro did not declare it, so it is not in the `inventory`
/// registry: the registry of the adapter holds it only after
/// `register_explicit::<Replacement>()`. No other specification registers it.
#[derive(Clone, server_fn::serde::Serialize, server_fn::serde::Deserialize)]
#[serde(crate = "server_fn::serde")]
struct Replacement {}

impl ServerFn for Replacement {
    const PATH: &'static str = "/api/replaceable";
    type Client = <NoLayers as ServerFn>::Client;
    type Server = <NoLayers as ServerFn>::Server;
    type Protocol = server_fn::Http<server_fn::codec::PostUrl, server_fn::codec::Json>;
    type Output = String;
    type Error = ServerFnError;
    type InputStreamError = ServerFnError;
    type OutputStreamError = ServerFnError;

    async fn run_body(self) -> Result<String, ServerFnError> {
        Ok("registered later".into())
    }
}

// A function at a path of its own that takes `POST`; [`GainedGet`] adds `GET`
// to that path. No other specification calls it.
#[server(name = GainsAMethod, prefix = "/api", endpoint = "gains_a_method", server = crate::NtexServerFnBackend)]
async fn gains_a_method() -> Result<String, ServerFnError> {
    Ok("post".into())
}

/// A server function at the path of [`GainsAMethod`] that takes `GET`. The
/// `#[server]` macro did not declare it, so it is not in the `inventory`
/// registry: the registry of the adapter holds it only after
/// `register_explicit::<GainedGet>()`. No other specification registers it.
#[derive(Clone, server_fn::serde::Serialize, server_fn::serde::Deserialize)]
#[serde(crate = "server_fn::serde")]
struct GainedGet {}

impl ServerFn for GainedGet {
    const PATH: &'static str = "/api/gains_a_method";
    type Client = <NoLayers as ServerFn>::Client;
    type Server = <NoLayers as ServerFn>::Server;
    type Protocol = server_fn::Http<server_fn::codec::GetUrl, server_fn::codec::Json>;
    type Output = String;
    type Error = ServerFnError;
    type InputStreamError = ServerFnError;
    type OutputStreamError = ServerFnError;

    async fn run_body(self) -> Result<String, ServerFnError> {
        Ok("gained a method".into())
    }
}

/// A server function that the `#[server]` macro did not declare, so it is not
/// in the `inventory` registry: the registry of the adapter holds it only after
/// `register_explicit::<RegisteredLate>()`. No other specification registers
/// it.
#[derive(Clone, server_fn::serde::Serialize, server_fn::serde::Deserialize)]
#[serde(crate = "server_fn::serde")]
struct RegisteredLate {}

impl ServerFn for RegisteredLate {
    const PATH: &'static str = "/api/registered_late";
    type Client = <NoLayers as ServerFn>::Client;
    type Server = <NoLayers as ServerFn>::Server;
    type Protocol = server_fn::Http<server_fn::codec::PostUrl, server_fn::codec::Json>;
    type Output = String;
    type Error = ServerFnError;
    type InputStreamError = ServerFnError;
    type OutputStreamError = ServerFnError;

    async fn run_body(self) -> Result<String, ServerFnError> {
        Ok("registered late".into())
    }
}

/// The `Location` of another origin that [`Answer`] sets.
const IDENTITY_PROVIDER: &str = "https://idp.example/authorize";

/// What the server-function middleware of a function of the
/// `middleware_answers` specification answers.
#[derive(Clone, Copy, Debug)]
enum Answer {
    /// Without running the function, `302` with [`IDENTITY_PROVIDER`] as its
    /// `Location`.
    RedirectsToAnotherOrigin,
    /// Without running the function, `302` with `Location: /login`.
    RedirectsToAPath,
    /// Without running the function, `304` without a `Location`.
    AnswersNotModified,
    /// Without running the function, `201` with
    /// `Location: http://other.test/items/1`.
    CreatesElsewhere,
    /// After the function, a new `200` with the body `replaced`.
    Replaces,
    /// After the function, `Res::redirect` of the response of the function to
    /// [`IDENTITY_PROVIDER`].
    RedirectsItsResponse,
}

struct Answers(Answer);
struct Answering {
    answer: Answer,
    inner: server_fn::middleware::BoxedService<NtexRequest, NtexServerResponse>,
}

impl server_fn::middleware::Service<NtexRequest, NtexServerResponse> for Answering {
    fn run(
        &mut self,
        req: NtexRequest,
        _ser: fn(server_fn::error::ServerFnErrorErr) -> bytes::Bytes,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = NtexServerResponse> + Send>> {
        use server_fn::response::Res;
        match self.answer {
            Answer::RedirectsToAnotherOrigin => {
                drop(req);
                Box::pin(async {
                    NtexServerResponse::from(
                        ntex::web::HttpResponse::Found()
                            .header(header::LOCATION, IDENTITY_PROVIDER)
                            .build(),
                    )
                })
            }
            Answer::RedirectsToAPath => {
                drop(req);
                Box::pin(async {
                    NtexServerResponse::from(
                        ntex::web::HttpResponse::Found()
                            .header(header::LOCATION, "/login")
                            .build(),
                    )
                })
            }
            Answer::AnswersNotModified => {
                drop(req);
                Box::pin(async {
                    NtexServerResponse::from(ntex::web::HttpResponse::NotModified().build())
                })
            }
            Answer::CreatesElsewhere => {
                drop(req);
                Box::pin(async {
                    NtexServerResponse::from(
                        ntex::web::HttpResponse::Created()
                            .header(header::LOCATION, "http://other.test/items/1")
                            .build(),
                    )
                })
            }
            Answer::Replaces => {
                let answer = self.inner.run(req);
                Box::pin(async move {
                    drop(answer.await);
                    NtexServerResponse::from(ntex::web::HttpResponse::Ok().body("replaced"))
                })
            }
            Answer::RedirectsItsResponse => {
                let answer = self.inner.run(req);
                Box::pin(async move {
                    let mut response = answer.await;
                    response.redirect(IDENTITY_PROVIDER);
                    response
                })
            }
        }
    }
}

impl server_fn::middleware::Layer<NtexRequest, NtexServerResponse> for Answers {
    fn layer(
        &self,
        inner: server_fn::middleware::BoxedService<NtexRequest, NtexServerResponse>,
    ) -> server_fn::middleware::BoxedService<NtexRequest, NtexServerResponse> {
        server_fn::middleware::BoxedService::new(
            inner.ser,
            Answering {
                answer: self.0,
                inner,
            },
        )
    }
}

#[server(name = RedirectedAway, prefix = "/api", endpoint = "redirected_away", server = crate::NtexServerFnBackend)]
#[middleware(Answers(Answer::RedirectsToAnotherOrigin))]
async fn redirected_away() -> Result<String, ServerFnError> {
    Ok("ran".into())
}

#[server(name = RedirectedToLogin, prefix = "/api", endpoint = "redirected_to_login", server = crate::NtexServerFnBackend)]
#[middleware(Answers(Answer::RedirectsToAPath))]
async fn redirected_to_login() -> Result<String, ServerFnError> {
    Ok("ran".into())
}

#[server(name = AnsweredNotModified, prefix = "/api", endpoint = "answered_not_modified", server = crate::NtexServerFnBackend)]
#[middleware(Answers(Answer::AnswersNotModified))]
async fn answered_not_modified() -> Result<String, ServerFnError> {
    Ok("ran".into())
}

#[server(name = CreatedElsewhere, prefix = "/api", endpoint = "created_elsewhere", server = crate::NtexServerFnBackend)]
#[middleware(Answers(Answer::CreatesElsewhere))]
async fn created_elsewhere() -> Result<String, ServerFnError> {
    Ok("ran".into())
}

#[server(name = Replaced, prefix = "/api", endpoint = "replaced", server = crate::NtexServerFnBackend)]
#[middleware(Answers(Answer::Replaces))]
async fn replaced() -> Result<String, ServerFnError> {
    Ok("ran".into())
}

#[server(name = RedirectedResponse, prefix = "/api", endpoint = "redirected_response", server = crate::NtexServerFnBackend)]
#[middleware(Answers(Answer::RedirectsItsResponse))]
async fn redirected_response() -> Result<String, ServerFnError> {
    Ok("ran".into())
}

/// A server-function middleware that, once the service it wraps has answered,
/// calls `Res::redirect` with [`IDENTITY_PROVIDER`] on the response and adds
/// `x-layer: redirects` to it.
struct RedirectsAfterTheFunction;
struct RedirectingAfterTheFunction(
    server_fn::middleware::BoxedService<NtexRequest, NtexServerResponse>,
);

impl server_fn::middleware::Service<NtexRequest, NtexServerResponse>
    for RedirectingAfterTheFunction
{
    fn run(
        &mut self,
        req: NtexRequest,
        _ser: fn(server_fn::error::ServerFnErrorErr) -> bytes::Bytes,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = NtexServerResponse> + Send>> {
        use server_fn::response::Res;
        let answer = self.0.run(req);
        Box::pin(async move {
            let mut response = answer.await;
            response.redirect(IDENTITY_PROVIDER);
            response.with_mut(|native| {
                native.headers_mut().append(
                    header::HeaderName::from_static("x-layer"),
                    header::HeaderValue::from_static("redirects"),
                )
            });
            response
        })
    }
}

impl server_fn::middleware::Layer<NtexRequest, NtexServerResponse> for RedirectsAfterTheFunction {
    fn layer(
        &self,
        inner: server_fn::middleware::BoxedService<NtexRequest, NtexServerResponse>,
    ) -> server_fn::middleware::BoxedService<NtexRequest, NtexServerResponse> {
        server_fn::middleware::BoxedService::new(inner.ser, RedirectingAfterTheFunction(inner))
    }
}

/// The body of [`RedirectsTo`] and [`RedirectsToBehindALayer`]: calls
/// `redirect` with `target`, then fails when `fails` says so.
fn redirect_and_answer(target: &str, fails: bool) -> Result<String, ServerFnError> {
    crate::redirect(target);
    if fails {
        Err(ServerFnError::new("boom"))
    } else {
        Ok("done".to_owned())
    }
}

#[server(name = RedirectsTo, prefix = "/api", endpoint = "redirects_to", server = crate::NtexServerFnBackend)]
async fn redirects_to(target: String, fails: bool) -> Result<String, ServerFnError> {
    redirect_and_answer(&target, fails)
}

#[server(name = RedirectsToBehindALayer, prefix = "/api", endpoint = "redirects_to_behind_a_layer", server = crate::NtexServerFnBackend)]
#[middleware(RedirectsAfterTheFunction)]
async fn redirects_to_behind_a_layer(target: String, fails: bool) -> Result<String, ServerFnError> {
    redirect_and_answer(&target, fails)
}

/// The body of [`RedirectsTo`] and [`RedirectsToBehindALayer`] that succeed.
const DONE: &str = "\"done\"";
/// The body of [`RedirectsTo`] and [`RedirectsToBehindALayer`] that fail.
const BOOM: &str = "ServerError|boom";

/// A form post of `http://example.test:8080/form` (`accept: text/html` and
/// that `referer`) to the function that calls `redirect` with `target` and
/// fails when `fails` says so: [`RedirectsToBehindALayer`] when `layered`,
/// otherwise [`RedirectsTo`].
fn redirecting_form_post(target: &str, fails: bool, layered: bool) -> RequestSpec {
    let uri = if layered {
        RedirectsToBehindALayer::PATH
    } else {
        RedirectsTo::PATH
    };
    RequestSpec {
        uri: uri.into(),
        body: url::form_urlencoded::Serializer::new(String::new())
            .append_pair("target", target)
            .append_pair("fails", if fails { "true" } else { "false" })
            .finish(),
        accept: vec!["text/html"],
        referer: Some("http://example.test:8080/form"),
        ..Default::default()
    }
}

/// On every mount: a `302` whose one `Location` line is `location`, whose
/// field of a server-function error is `error_of`, whose `x-layer` lines are
/// `layers`, and whose body is `body`.
fn redirect_on_every_mount(
    location: &'static str,
    error_of: Option<&'static str>,
    layers: &'static [&'static str],
    body: &'static str,
) -> impl Fn(&Vec<(Mount, Snapshot)>) -> AssertionResult {
    on_every_mount(move |response| {
        let failures = [
            have_status(302)(response),
            have_header("location", Some(location))(response),
            have_header(server_fn::error::SERVER_FN_ERROR_HEADER, error_of)(response),
            have_header_lines("x-layer", layers)(response),
            have_body(body)(response),
        ]
        .into_iter()
        .filter_map(Result::err)
        .flat_map(|error| error.message)
        .collect::<Vec<_>>();
        if failures.is_empty() {
            Ok(())
        } else {
            Err(AssertionError::new(failures))
        }
    })
}

/// A request without a body to the function whose middleware answers as
/// `answer`, with the `Accept` field line `accept` and that `referer`.
fn answered_spec(
    answer: Answer,
    accept: &'static str,
    referer: Option<&'static str>,
) -> RequestSpec {
    let uri = match answer {
        Answer::RedirectsToAnotherOrigin => RedirectedAway::PATH,
        Answer::RedirectsToAPath => RedirectedToLogin::PATH,
        Answer::AnswersNotModified => AnsweredNotModified::PATH,
        Answer::CreatesElsewhere => CreatedElsewhere::PATH,
        Answer::Replaces => Replaced::PATH,
        Answer::RedirectsItsResponse => RedirectedResponse::PATH,
    };
    RequestSpec {
        uri: uri.into(),
        body: String::new(),
        accept: vec![accept],
        referer,
        ..Default::default()
    }
}

/// The server functions of the `middleware_layers` specification, by the
/// number of `#[middleware]` attributes they carry.
#[derive(Clone, Copy)]
enum Layers {
    None,
    One,
    Two,
}

fn layered_spec(layers: Layers) -> RequestSpec {
    let uri = match layers {
        Layers::None => NoLayers::PATH,
        Layers::One => OneLayer::PATH,
        Layers::Two => TwoLayers::PATH,
    };
    RequestSpec {
        uri: uri.into(),
        body: String::new(),
        ..Default::default()
    }
}

#[derive(Clone)]
struct RequestSpec {
    uri: String,
    method: &'static str,
    body: String,
    /// The `Accept` field lines of the request, in their order.
    accept: Vec<&'static str>,
    referer: Option<&'static str>,
    /// The `Host` field lines of the request, in their order.
    hosts: Vec<&'static str>,
    limit: usize,
    /// The `Content-Length` field lines of the request, in their order.
    declared: Vec<&'static str>,
    /// The lengths of the chunks of the body, in order, as [`chunked`] takes
    /// them.
    pieces: &'static [usize],
}
impl Default for RequestSpec {
    fn default() -> Self {
        Self {
            uri: EchoName::PATH.into(),
            method: "POST",
            body: "name=Alice".into(),
            accept: vec!["application/json"],
            referer: None,
            hosts: vec!["example.test:8080"],
            limit: crate::DEFAULT_PAYLOAD_LIMIT,
            declared: Vec::new(),
            pieces: &[],
        }
    }
}

impl RequestSpec {
    /// The call that this specification describes, whose body arrives in
    /// the chunks that [`chunked`] cuts.
    fn call(self) -> Call {
        let mut call = Call {
            method: self.method,
            target: self.uri.clone(),
            ..Call::default()
        }
        .header("content-type", content_type(&self.uri));
        for value in self.hosts {
            call = call.header("host", value);
        }
        for value in self.accept {
            call = call.header("accept", value);
        }
        if let Some(value) = self.referer {
            call = call.header("referer", value);
        }
        for value in self.declared {
            call = call.header("content-length", value);
        }
        call.body(chunked(self.body.as_bytes(), self.pieces))
    }
}

/// The `Content-Type` of a call of the function at `uri`.
fn content_type(uri: &str) -> &'static str {
    if uri == DrainStreamingInput::PATH || uri == CountReadBytes::PATH {
        "application/octet-stream"
    } else {
        "application/x-www-form-urlencoded"
    }
}

/// `body` cut into chunks of the lengths `pieces`, in order, empty chunks
/// included. When `pieces` is empty, an empty body has no chunk and any other
/// body is one chunk.
///
/// # Panics
///
/// When `pieces` is not empty and its lengths do not add up to the length of
/// `body`.
fn chunked(body: &[u8], pieces: &[usize]) -> Vec<Vec<u8>> {
    if pieces.is_empty() {
        return if body.is_empty() {
            Vec::new()
        } else {
            vec![body.to_vec()]
        };
    }
    assert_eq!(
        pieces.iter().sum::<usize>(),
        body.len(),
        "the lengths of the chunks add up to the length of the body"
    );
    let mut rest = body;
    pieces
        .iter()
        .map(|length| {
            let (chunk, tail) = rest.split_at(*length);
            rest = tail;
            chunk.to_vec()
        })
        .collect()
}

/// The status of the answer of the default service of an application of
/// this file, which no route of the adapter and no function of this file
/// answers with.
const DEFAULT_SERVICE_STATUS: u16 = 418;
/// The body of the answer of the default service of an application of this
/// file.
const DEFAULT_SERVICE_BODY: &str = "the default service of the application";
/// The status of the answer of a handler of the application: in
/// [`handled_alongside`], and in [`applications_own_handler`] when no
/// function takes the request. No route of the adapter and no function of
/// this file answers with it.
const APPLICATION_STATUS: u16 = 299;

/// The default service of an application of this file.
fn applications_default_service() -> ntex::web::Route<()> {
    ntex::web::to(|| async {
        ntex::web::HttpResponse::builder(StatusCode::from_u16(DEFAULT_SERVICE_STATUS).unwrap())
            .body(DEFAULT_SERVICE_BODY)
    })
}

/// The default service of an application of this file.
#[derive(Clone, Copy, Debug)]
enum ApplicationDefault {
    /// [`applications_default_service`].
    OfItsOwn,
    /// None: ntex answers what reaches it.
    OfNtex,
}

/// How the adapter is mounted to serve the server functions of a
/// specification.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mount {
    /// The route of `handle_server_fns` at `/api/{tail}*`.
    CatchAll,
    /// The routes that `register_leptos_routes` registers on the
    /// `ServiceConfig` of `App::configure` for the path of each function.
    PerPathConfig,
    /// The routes that `LeptosRoutes::leptos_routes` registers on the `App`
    /// for the path of each function.
    PerPathApp,
}

impl Mount {
    /// Every mount.
    const ALL: [Self; 3] = [Self::CatchAll, Self::PerPathConfig, Self::PerPathApp];
    /// The mounts that register a route for the path of each function.
    const BY_PATH: [Self; 2] = [Self::PerPathConfig, Self::PerPathApp];

    /// `app` with the routes of this mount and
    /// [`applications_default_service`].
    fn on<M, F>(self, app: NtexApp<(), (), (), M, F>) -> ntex::web::AppServices<(), (), (), M, F>
    where
        F: ntex::service::ServiceFactory<
                (),
                ntex::web::WebRequest<()>,
                Res = ntex::web::WebRequest<()>,
                Error = ntex::web::WebError<(), ntex::web::DefaultError>,
                InitError = ntex::error::Failure,
            >,
    {
        self.routes_on(app)
            .default_service(applications_default_service())
    }

    /// `app` with the routes of this mount and without a default service.
    fn routes_on<M, F>(
        self,
        app: NtexApp<(), (), (), M, F>,
    ) -> ntex::web::AppServices<(), (), (), M, F>
    where
        F: ntex::service::ServiceFactory<
                (),
                ntex::web::WebRequest<()>,
                Res = ntex::web::WebRequest<()>,
                Error = ntex::web::WebError<(), ntex::web::DefaultError>,
                InitError = ntex::error::Failure,
            >,
    {
        use crate::LeptosRoutes;
        match self {
            Self::CatchAll => app.route("/api/{tail}*", handle_server_fns()),
            Self::PerPathConfig => {
                let routes = crate::generate_route_list(UnitApp);
                app.configure(move |cfg| register_leptos_routes(cfg, routes, unit_shell))
            }
            Self::PerPathApp => app.leptos_routes(crate::generate_route_list(UnitApp), unit_shell),
        }
    }
}

/// What serves the server functions of a specification.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Registration {
    /// The routes of the mount of the adapter.
    Mounted(Mount),
    /// A handler of the application that runs the service of
    /// `get_server_fn_service` and returns its response.
    OwnHandler,
}

impl Registration {
    /// Each mount of [`Mount::ALL`] and the handler of the application.
    const ALL: [Self; 4] = [
        Self::Mounted(Mount::CatchAll),
        Self::Mounted(Mount::PerPathConfig),
        Self::Mounted(Mount::PerPathApp),
        Self::OwnHandler,
    ];
}

/// The responses to `spec` on each mount of [`Mount::ALL`], each from an
/// application of its own.
async fn on_every_mount_answer(spec: RequestSpec) -> Vec<(Mount, Snapshot)> {
    answers_on(spec, &Mount::ALL).await
}

/// The responses to `spec` on each mount of `mounts`, each from an
/// application of its own.
async fn answers_on(spec: RequestSpec, mounts: &'static [Mount]) -> Vec<(Mount, Snapshot)> {
    answers_on_applications(spec, mounts, ApplicationDefault::OfItsOwn).await
}

/// The responses to `spec` on each mount of `mounts`, each from an
/// application of its own whose default service `default` names.
async fn answers_on_applications(
    spec: RequestSpec,
    mounts: &'static [Mount],
    default: ApplicationDefault,
) -> Vec<(Mount, Snapshot)> {
    let mut answers = Vec::new();
    for mount in mounts {
        let app = test::init_service(application_with(
            spec.limit,
            Registration::Mounted(*mount),
            default,
        ))
        .await;
        answers.push((*mount, support::http::call(&app, spec.clone().call()).await));
    }
    answers
}

/// The answer of a server function of this file that answered.
fn answered_by_the_function() -> Answered {
    Answered {
        status: 200,
        allow: None,
        cache_control: None,
    }
}

/// The refusal of the adapter of a path under its prefix that no function
/// has.
fn refused_as_no_function() -> Answered {
    Answered {
        status: 400,
        allow: None,
        cache_control: Some("no-store".to_owned()),
    }
}

/// The refusal of the adapter of a method that no function of the path
/// takes, at the path of a function of `POST`.
fn refused_as_another_method() -> Answered {
    Answered {
        status: 405,
        allow: Some("POST".to_owned()),
        cache_control: Some("no-store".to_owned()),
    }
}

/// The refusal of the adapter of a call whose body is beyond the payload
/// limit.
fn refused_as_beyond_the_limit() -> Answered {
    Answered {
        status: 413,
        allow: None,
        cache_control: Some("no-store".to_owned()),
    }
}

/// The refusal of the adapter of a call without an open `RequestScope`.
fn refused_for_the_missing_scope() -> Answered {
    Answered {
        status: 500,
        allow: None,
        cache_control: Some("no-store".to_owned()),
    }
}

/// The answer of [`applications_default_service`].
fn answered_by_the_default_service() -> Answered {
    Answered {
        status: DEFAULT_SERVICE_STATUS,
        allow: None,
        cache_control: None,
    }
}

/// The answer of a handler of the application with [`APPLICATION_STATUS`].
fn answered_by_the_handler_of_the_application() -> Answered {
    Answered {
        status: APPLICATION_STATUS,
        allow: None,
        cache_control: None,
    }
}

/// The answers to four requests under the prefix of the server functions.
#[derive(Debug, PartialEq)]
struct AnswerOfEach {
    /// `POST` at the path of [`EchoName`].
    the_function: Answered,
    /// `GET` at the path of [`EchoNameGet`], with its arguments.
    a_function_of_get: Answered,
    /// `POST` at `/api/does_not_exist`, the path of no function.
    a_path_without_a_function: Answered,
    /// `GET` at the path of [`EchoName`], whose function takes `POST`.
    another_method: Answered,
}

/// The [`AnswerOfEach`] of [`application`] of each way of
/// [`Registration::ALL`], each request from an application of its own.
async fn answers_by_what_serves_the_functions() -> Vec<(Registration, AnswerOfEach)> {
    let mut answers = Vec::new();
    for registration in Registration::ALL {
        let answer =
            |spec: RequestSpec| async move { Answered::of(&served(spec, registration).await.head) };
        answers.push((
            registration,
            AnswerOfEach {
                the_function: answer(RequestSpec::default()).await,
                a_function_of_get: answer(get_spec(&["application/json"], None)).await,
                a_path_without_a_function: answer(RequestSpec {
                    uri: "/api/does_not_exist".into(),
                    ..Default::default()
                })
                .await,
                another_method: answer(RequestSpec {
                    method: "GET",
                    ..Default::default()
                })
                .await,
            },
        ));
    }
    answers
}

/// The responses to `spec` from each way of [`Registration::ALL`], each from
/// an application of its own.
async fn served_each_way(spec: RequestSpec) -> Vec<(Registration, Snapshot)> {
    let mut answers = Vec::new();
    for registration in Registration::ALL {
        answers.push((registration, served(spec.clone(), registration).await));
    }
    answers
}

/// What a call of [`Watched`] shows.
#[derive(Clone, Debug, PartialEq)]
struct WatchedCall {
    /// The status of its answer.
    status: u16,
    /// The `Content-Type` of its answer.
    content_type: Option<String>,
    /// The `Cache-Control` of its answer.
    cache_control: Option<String>,
    /// The body of its answer.
    body: String,
    /// The runs of [`WatchedRuns`] during the call.
    runs: WatchedRuns,
}

/// The answer to a call of [`Watched`] with `body` and the `Content-Length`
/// lines `declared`, under a payload limit of 64 bytes, from each way of
/// [`Registration::ALL`], each from an application of its own.
async fn watched_each_way(
    declared: Vec<&'static str>,
    body: String,
) -> Vec<(Registration, WatchedCall)> {
    let spec = RequestSpec {
        uri: Watched::PATH.into(),
        body,
        limit: 64,
        declared,
        ..Default::default()
    };
    let mut answers = Vec::new();
    for registration in Registration::ALL {
        let before = WATCHED_RUNS.with(std::cell::Cell::get);
        let answer = served(spec.clone(), registration).await;
        let after = WATCHED_RUNS.with(std::cell::Cell::get);
        let runs = after.since(before);
        answers.push((
            registration,
            WatchedCall {
                status: answer.head.status,
                content_type: answer.head.field("content-type"),
                cache_control: answer.head.field("cache-control"),
                body: String::from_utf8_lossy(&answer.body).into_owned(),
                runs,
            },
        ));
    }
    answers
}

/// The status of the answer to each call of [`Watched`] with the
/// `Content-Length` lines and the body of a pair of `calls`, in order, and the
/// runs of [`WatchedRuns`] during it, from one application with a payload
/// limit of 64 bytes whose handler runs one service of
/// `get_server_fn_service` for all of them.
async fn one_service_answers(
    calls: Vec<(Vec<&'static str>, &'static str)>,
) -> Vec<(u16, WatchedRuns)> {
    let service = std::rc::Rc::new(std::cell::RefCell::new(
        crate::get_server_fn_service(Watched::PATH, &Method::POST)
            .expect("the function is registered"),
    ));
    let app = NtexApp::new()
        .with_config(
            ntex::web::WebAppConfig::new()
                .set_value(crate::LeptosServerFnConfig::new().with_payload_limit(64)),
        )
        .route(
            Watched::PATH,
            ntex::web::post().to(
                move |req: ntex::web::HttpRequest, payload: ntex::web::types::Payload| {
                    let service = std::rc::Rc::clone(&service);
                    async move {
                        let run = service
                            .borrow_mut()
                            .run(NtexRequest::from((req, payload.into_inner())));
                        run.await.take()
                    }
                },
            ),
        )
        .default_service(applications_default_service());
    let app = test::init_service(app).await;
    let mut answers = Vec::new();
    for (declared, body) in calls {
        let spec = RequestSpec {
            uri: Watched::PATH.into(),
            body: body.into(),
            limit: 64,
            declared,
            ..Default::default()
        };
        let before = WATCHED_RUNS.with(std::cell::Cell::get);
        let answer = support::http::call(&app, spec.call()).await;
        let after = WATCHED_RUNS.with(std::cell::Cell::get);
        let runs = after.since(before);
        answers.push((answer.head.status, runs));
    }
    answers
}

/// `call` from each way of [`Registration::ALL`].
fn each_way_shows(call: WatchedCall) -> Vec<(Registration, WatchedCall)> {
    Registration::ALL
        .into_iter()
        .map(|registration| (registration, call.clone()))
        .collect()
}

/// The answer that refuses a call of [`Watched`] as too large under a limit
/// of 64 bytes, before the middleware and the function run.
fn refused_as_too_large() -> WatchedCall {
    WatchedCall {
        status: 413,
        content_type: Some("text/plain; charset=utf-8".to_owned()),
        cache_control: Some("no-store".to_owned()),
        body: "payload exceeds limit of 64 bytes".to_owned(),
        runs: WatchedRuns {
            expression: 0,
            layer: 0,
            body: 0,
        },
    }
}

/// The answer of [`Watched`] that ran with its middleware and answered
/// `length`.
fn ran_answering(length: &str) -> WatchedCall {
    WatchedCall {
        status: 200,
        content_type: Some("application/json".to_owned()),
        cache_control: None,
        body: length.to_owned(),
        runs: WatchedRuns {
            expression: 1,
            layer: 1,
            body: 1,
        },
    }
}

/// `assertion` over the response of each mount, naming the mounts on which
/// it fails.
fn on_every_mount(
    assertion: impl Fn(&Snapshot) -> AssertionResult,
) -> impl Fn(&Vec<(Mount, Snapshot)>) -> AssertionResult {
    on_each("on", assertion)
}

/// `assertion` over the responses of `mounts`, naming the mounts on which it
/// fails and the mounts of `mounts` without a response.
fn on_mounts(
    mounts: &'static [Mount],
    assertion: impl Fn(&Snapshot) -> AssertionResult,
) -> impl Fn(&Vec<(Mount, Snapshot)>) -> AssertionResult {
    move |answers| {
        let failures = mounts
            .iter()
            .filter_map(|mount| {
                let Some((_, response)) = answers.iter().find(|(label, _)| label == mount) else {
                    return Some(format!("on {mount:?}: no response"));
                };
                assertion(response)
                    .err()
                    .map(|error| format!("on {mount:?}: {}", error.message.join("; ")))
            })
            .collect::<Vec<_>>();
        if failures.is_empty() {
            Ok(())
        } else {
            Err(AssertionError::new(failures))
        }
    }
}

/// `assertion` over the response of each way of serving the function,
/// naming the ways on which it fails.
fn each_way(
    assertion: impl Fn(&Snapshot) -> AssertionResult,
) -> impl Fn(&Vec<(Registration, Snapshot)>) -> AssertionResult {
    on_each("served by", assertion)
}

/// `assertion` over each response of a list, naming after `by` the labels of
/// the responses on which it fails.
fn on_each<L: std::fmt::Debug>(
    by: &'static str,
    assertion: impl Fn(&Snapshot) -> AssertionResult,
) -> impl Fn(&Vec<(L, Snapshot)>) -> AssertionResult {
    move |answers| {
        let failures = answers
            .iter()
            .filter_map(|(label, response)| {
                assertion(response)
                    .err()
                    .map(|error| format!("{by} {label:?}: {}", error.message.join("; ")))
            })
            .collect::<Vec<_>>();
        if failures.is_empty() {
            Ok(())
        } else {
            Err(AssertionError::new(failures))
        }
    }
}

/// The handler of [`Registration::OwnHandler`]: the response of the service
/// of `get_server_fn_service`, or [`APPLICATION_STATUS`] with an empty body
/// when there is none.
async fn applications_own_handler(
    req: ntex::web::HttpRequest,
    payload: ntex::web::types::Payload,
) -> ntex::web::HttpResponse {
    let Some(mut service) = crate::get_server_fn_service(req.path(), req.method()) else {
        return ntex::web::HttpResponse::builder(StatusCode::from_u16(APPLICATION_STATUS).unwrap())
            .build();
    };
    service
        .run(NtexRequest::from((req, payload.into_inner())))
        .await
        .take()
}

async fn response(spec: RequestSpec, mount: Mount) -> Snapshot {
    served(spec, Registration::Mounted(mount)).await
}

async fn served(spec: RequestSpec, registration: Registration) -> Snapshot {
    let limit = spec.limit;
    served_call(spec.call(), limit, registration).await
}

/// An application with the payload limit `limit` whose server functions
/// `registration` serves, with [`applications_default_service`].
fn application(
    limit: usize,
    registration: Registration,
) -> ntex::web::AppServices<(), (), (), ntex::service::Identity, ntex::web::stack::Filter<(), ()>> {
    application_with(limit, registration, ApplicationDefault::OfItsOwn)
}

/// An application with the payload limit `limit` whose server functions
/// `registration` serves and whose default service `default` names.
fn application_with(
    limit: usize,
    registration: Registration,
    default: ApplicationDefault,
) -> ntex::web::AppServices<(), (), (), ntex::service::Identity, ntex::web::stack::Filter<(), ()>> {
    let app = NtexApp::new().with_config(
        ntex::web::WebAppConfig::new()
            .set_value(crate::LeptosServerFnConfig::new().with_payload_limit(limit)),
    );
    let app = match registration {
        Registration::Mounted(mount) => mount.routes_on(app),
        Registration::OwnHandler => app.route(
            "/api/{tail}*",
            ntex::web::route().to(applications_own_handler),
        ),
    };
    match default {
        ApplicationDefault::OfItsOwn => app.default_service(applications_default_service()),
        ApplicationDefault::OfNtex => app,
    }
}

/// The response to `call` from [`application`] of `limit` and
/// `registration`.
async fn served_call(call: Call, limit: usize, registration: Registration) -> Snapshot {
    let app = test::init_service(application(limit, registration)).await;
    support::http::call(&app, call).await
}

/// `{"name": "Alice"}` in CBOR (RFC 8949): `A1` a map of one pair,
/// `64 6E 61 6D 65` the text "name", `65 41 6C 69 63 65` the text "Alice".
const ALICE_IN_CBOR: [u8; 12] = [
    0xA1, 0x64, 0x6E, 0x61, 0x6D, 0x65, 0x65, 0x41, 0x6C, 0x69, 0x63, 0x65,
];

/// The responses on each mount of [`Mount::ALL`] to a call of
/// [`EchoNameCbor`] with [`ALICE_IN_CBOR`] in the chunks of `pieces`, under
/// the payload limit `limit`.
async fn cbor_answers(pieces: &'static [usize], limit: usize) -> Vec<(Mount, Snapshot)> {
    let call = Call::post(EchoNameCbor::PATH)
        .header("host", "example.test:8080")
        .header("content-type", "application/cbor")
        .header("accept", "application/json")
        .body(chunked(&ALICE_IN_CBOR, pieces));
    let mut answers = Vec::new();
    for mount in Mount::ALL {
        let answer = served_call(call.clone(), limit, Registration::Mounted(mount)).await;
        answers.push((mount, answer));
    }
    answers
}

/// The responses on each mount of [`Mount::ALL`] to a call of the function
/// at `uri` under a payload limit of 16 bytes, whose body is `first` and
/// then fails with `PayloadError::Incomplete`.
async fn answers_to_a_body_failing_after(
    uri: &'static str,
    first: &'static str,
) -> Vec<(Mount, Snapshot)> {
    let mut answers = Vec::new();
    for mount in Mount::ALL {
        let app = test::init_service(
            mount.on(NtexApp::new().with_config(
                ntex::web::WebAppConfig::new()
                    .set_value(crate::LeptosServerFnConfig::new().with_payload_limit(16)),
            )),
        )
        .await;
        let body = futures::stream::iter([
            Ok(ntex::util::Bytes::from_static(first.as_bytes())),
            Err(ntex::http::error::PayloadError::Incomplete(None)),
        ]);
        let mut request = test::TestRequest::with_uri(uri)
            .method(Method::POST)
            .header(header::HOST, "example.test:8080")
            .header(header::CONTENT_TYPE, content_type(uri))
            .header(header::ACCEPT, "application/json")
            .to_request();
        request.replace_payload(ntex::http::Payload::Stream(Box::pin(body)));
        answers.push((mount, support::http::answer(&app, request).await));
    }
    answers
}
/// The response to the call of [`RedirectToAbout`] from the catch-all mount,
/// with an `Accept` field line for each of `accept`, in their order.
async fn redirected_to_about(accept: &'static [&'static [u8]]) -> Snapshot {
    let spec = RequestSpec {
        uri: RedirectToAbout::PATH.into(),
        body: String::new(),
        accept: Vec::new(),
        ..Default::default()
    };
    let limit = spec.limit;
    let mut call = spec.call();
    for line in accept {
        call = call.header("accept", line);
    }
    served_call(call, limit, Registration::Mounted(Mount::CatchAll)).await
}
fn have_client_redirect(response: &Snapshot) -> AssertionResult {
    equal(true)(&!response.head.values(REDIRECT_HEADER).is_empty())
}
/// The error of [`AlwaysErr`] as `ServerFnError` serializes it: its variant
/// `ServerError` and the message that `ServerFnError::new` gave it.
const THE_ERROR_OF_ALWAYS_ERR: &str = "ServerError|boom";

/// One `Location` line to `page`, with its query, whose query ends with the
/// two pairs that `ServerFnUrlError::to_url` of server_fn appends for the
/// error of [`AlwaysErr`]: `__path`, the path of the function, and `__err`,
/// its error in base64 with the URL-safe alphabet.
fn carry_the_error_of_the_function_to(page: &'static str) -> impl Fn(&Snapshot) -> AssertionResult {
    move |response| {
        let locations = response.head.values("location");
        let read = match locations.as_slice() {
            [only] => read_the_error_of_a_function(only),
            _ => None,
        };
        let expected = (
            page.to_owned(),
            AlwaysErr::PATH.to_owned(),
            THE_ERROR_OF_ALWAYS_ERR.as_bytes().to_vec(),
        );
        if read.as_ref() == Some(&expected) {
            Ok(())
        } else {
            Err(AssertionError::new(vec![format!(
                "expected one Location line to {page} with the error {THE_ERROR_OF_ALWAYS_ERR:?} of {}, got {:?}",
                AlwaysErr::PATH,
                locations
                    .iter()
                    .map(|line| String::from_utf8_lossy(line))
                    .collect::<Vec<_>>()
            )]))
        }
    }
}

/// The page of `location`, with the fields of its query before the last two,
/// and the path of the function and the decoded error of its query, when
/// that query ends with the pairs `__path` and `__err`, in this order, and
/// `__err` is base64 with the URL-safe alphabet.
fn read_the_error_of_a_function(location: &[u8]) -> Option<(String, String, Vec<u8>)> {
    use base64::Engine as _;
    let (path, query) = std::str::from_utf8(location).ok()?.split_once('?')?;
    let fields = query.split('&').collect::<Vec<_>>();
    let [page_fields @ .., path_field, error_field] = fields.as_slice() else {
        return None;
    };
    let pairs = url::form_urlencoded::parse(format!("{path_field}&{error_field}").as_bytes())
        .into_owned()
        .collect::<Vec<_>>();
    let [(path_key, function), (error_key, error)] = pairs.as_slice() else {
        return None;
    };
    if path_key != "__path" || error_key != "__err" {
        return None;
    }
    let error = base64::engine::general_purpose::URL_SAFE
        .decode(error)
        .ok()?;
    let page = if page_fields.is_empty() {
        path.to_owned()
    } else {
        format!("{path}?{}", page_fields.join("&"))
    };
    Some((page, function.clone(), error))
}

/// The answer of `Res::error_response` for the error of [`AlwaysErr`]: the
/// status 500 and the error as its body, by the rustdoc of that method in
/// server_fn, with the path of the function in the field by which the client
/// of server_fn tells the error of a server function; and no `Location`.
fn be_the_error_of_the_function(response: &Snapshot) -> AssertionResult {
    let failures = [
        have_status(500)(response),
        have_header("location", None)(response),
        have_header(
            server_fn::error::SERVER_FN_ERROR_HEADER,
            Some(AlwaysErr::PATH),
        )(response),
        have_body(THE_ERROR_OF_ALWAYS_ERR)(response),
    ]
    .into_iter()
    .filter_map(Result::err)
    .flat_map(|error| error.message)
    .collect::<Vec<_>>();
    if failures.is_empty() {
        Ok(())
    } else {
        Err(AssertionError::new(failures))
    }
}
fn form_spec(accept: &'static str, referer: Option<&'static str>, error: bool) -> RequestSpec {
    RequestSpec {
        uri: if error {
            AlwaysErr::PATH
        } else {
            EchoName::PATH
        }
        .into(),
        body: if error { "" } else { "name=Alice" }.into(),
        accept: vec![accept],
        referer,
        ..Default::default()
    }
}
/// The form post of [`form_spec`] with the `Accept` field lines `accept`
/// and the `Host` field lines `hosts`.
fn form_post(
    accept: Vec<&'static str>,
    hosts: Vec<&'static str>,
    referer: Option<&'static str>,
    error: bool,
) -> RequestSpec {
    RequestSpec {
        accept,
        hosts,
        ..form_spec("text/html", referer, error)
    }
}
fn payload_spec(
    streaming: bool,
    length: usize,
    limit: usize,
    pieces: &'static [usize],
) -> RequestSpec {
    RequestSpec {
        uri: if streaming {
            DrainStreamingInput::PATH
        } else {
            EchoName::PATH
        }
        .into(),
        body: if streaming {
            "A".repeat(length)
        } else {
            format!("name={}", "A".repeat(length - 5))
        },
        limit,
        pieces,
        ..Default::default()
    }
}
/// How the function that [`payload_answers`] calls reads the body.
#[derive(Clone, Copy)]
enum Reading {
    /// As the text of a form, which [`EchoName`] reads whole.
    Text,
    /// As the bytes of CBOR, which [`EchoNameCbor`] reads whole; the body is
    /// [`ALICE_IN_CBOR`].
    Bytes,
    /// As a stream, which [`DrainStreamingInput`] drains.
    Stream,
    /// As a stream whose failure [`CountReadBytes`] ignores, answering with
    /// the number of bytes it read before it.
    StreamWhoseFailureItIgnores,
}

/// The responses on each mount of [`Mount::ALL`] to a call of the function
/// that reads its body as `reading`, whose body has `length` bytes in the
/// chunks of `pieces`, with the `Content-Length` field lines `declared`,
/// under the payload limit `limit`. The form of [`Reading::Text`] is
/// `name=` and `name` when `name` is given, and a run of `A` otherwise.
///
/// # Panics
///
/// For [`Reading::Bytes`], when `length` is not the length of
/// [`ALICE_IN_CBOR`] or `declared` is not empty; when `name` is given and
/// `reading` is not [`Reading::Text`] or the form is not `length` bytes long.
async fn payload_answers(
    reading: Reading,
    name: Option<&'static str>,
    length: usize,
    limit: usize,
    pieces: &'static [usize],
    declared: Vec<&'static str>,
) -> Vec<(Mount, Snapshot)> {
    assert!(
        name.is_none() || matches!(reading, Reading::Text),
        "only the form of a function that reads text names someone"
    );
    let spec = match reading {
        Reading::Text => match name {
            None => payload_spec(false, length, limit, pieces),
            Some(name) => {
                let body = format!("name={name}");
                assert_eq!(body.len(), length, "the form {body} is `length` bytes long");
                RequestSpec {
                    body,
                    ..payload_spec(false, length, limit, pieces)
                }
            }
        },
        Reading::Stream => payload_spec(true, length, limit, pieces),
        Reading::StreamWhoseFailureItIgnores => RequestSpec {
            uri: CountReadBytes::PATH.into(),
            ..payload_spec(true, length, limit, pieces)
        },
        Reading::Bytes => {
            assert_eq!(
                length,
                ALICE_IN_CBOR.len(),
                "the body of a call that is read as bytes is ALICE_IN_CBOR"
            );
            assert!(
                declared.is_empty(),
                "a call that is read as bytes declares no length"
            );
            return cbor_answers(pieces, limit).await;
        }
    };
    on_every_mount_answer(RequestSpec { declared, ..spec }).await
}
/// The status and the `Location` that `redirect(path)` sets on the
/// `ResponseOptions` of a request with an `Accept` field line for each of
/// `accept`, in their order.
fn redirect_parts(path: &'static str, accept: &[&[u8]]) -> (Option<StatusCode>, Option<String>) {
    let _scope = crate::RequestScope::new();
    let mut request = test::TestRequest::with_uri("/");
    for line in accept {
        request = request.header(header::ACCEPT, *line);
    }
    let request = request.to_http_request();
    let owner = leptos::reactive::owner::Owner::new();
    owner.with(|| {
        provide_context(crate::Request::new(&request));
        let options = crate::ResponseOptions::default();
        provide_context(options.clone());
        crate::redirect(path);
        let parts = options
            .snapshot()
            .expect("redirect leaves the options open");
        (
            parts.status,
            support::http::field(&parts.headers, header::LOCATION),
        )
    })
}
fn lookup(path: &'static str, method: Method) -> bool {
    crate::get_server_fn_service(path, &method).is_some()
}

/// A request body the catch-all cannot hand to any function.
#[derive(Clone, Copy)]
enum UnusedBody {
    UnknownEndpoint,
    WrongMethod,
}

/// The length of the body of the request of [`unused_body`], whose chunks
/// have 16 bytes, by the payload limit of 64 bytes.
#[derive(Clone, Copy)]
enum BodyLength {
    /// Two chunks, 32 bytes.
    Below,
    /// Four chunks, 64 bytes.
    AtTheLimit,
    /// Eight chunks, 128 bytes.
    Beyond,
    /// Two chunks under a `content-length: 65` line.
    DeclaredBeyond,
}

/// Whether the head of the request of [`unused_body`] has the upgrade flag
/// that `RequestHead::upgrade` reads. The test request builder of ntex sets
/// it for a `Connection` field whose value holds `upgrade`.
#[derive(Clone, Copy)]
enum UpgradeFlag {
    Clear,
    Set,
}

/// What the answer to the request of `case` on `mount`, whose body is a
/// finite stream of 16-byte chunks of `length` under a payload limit of 64
/// bytes, shows of who answered it, and what the route took of that body by
/// the time it answered and while its answer was read.
async fn unused_body(
    case: UnusedBody,
    length: BodyLength,
    flag: UpgradeFlag,
    mount: Mount,
) -> (Answered, Taken) {
    let limit = 64;
    let app = test::init_service(
        mount.on(NtexApp::new().with_config(
            ntex::web::WebAppConfig::new()
                .set_value(crate::LeptosServerFnConfig::new().with_payload_limit(limit)),
        )),
    )
    .await;
    let (uri, method) = match case {
        UnusedBody::UnknownEndpoint => ("/api/does_not_exist", Method::POST),
        UnusedBody::WrongMethod => (EchoName::PATH, Method::GET),
    };
    let chunks = match length {
        BodyLength::Below | BodyLength::DeclaredBeyond => 2,
        BodyLength::AtTheLimit => 4,
        BodyLength::Beyond => 8,
    };
    let mut request = test::TestRequest::with_uri(uri)
        .method(method)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
    if let BodyLength::DeclaredBeyond = length {
        request = request.header(header::CONTENT_LENGTH, "65");
    }
    if let UpgradeFlag::Set = flag {
        request = request.header(header::CONNECTION, "upgrade");
    }
    let request = request.to_request();
    assert_eq!(
        request.head().upgrade(),
        matches!(flag, UpgradeFlag::Set),
        "the request of unused_body has the upgrade flag exactly for UpgradeFlag::Set"
    );
    let (answer, taken) = support::http::answered_to_a_body(&app, request, chunks).await;
    (Answered::of(&answer.head), taken)
}

/// [`unused_body`] of `case`, `length` and `flag` on each mount of `mounts`.
async fn unused_body_on(
    case: UnusedBody,
    length: BodyLength,
    flag: UpgradeFlag,
    mounts: &[Mount],
) -> Vec<(Mount, (Answered, Taken))> {
    let mut answers = Vec::new();
    for mount in mounts {
        answers.push((*mount, unused_body(case, length, flag, *mount).await));
    }
    answers
}

/// A POST without a body to `path`.
fn bodiless_post(path: &str) -> ntex::http::Request {
    test::TestRequest::with_uri(path)
        .method(Method::POST)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .header(header::ACCEPT, "application/json")
        .to_request()
}

/// The runs of the middleware factory of [`Counted`] while one application
/// on each mount answers two calls of [`Counted`], counted after the
/// application was built.
async fn factory_runs_for_two_calls() -> Vec<(Mount, usize)> {
    let mut runs = Vec::new();
    for mount in Mount::ALL {
        let app = test::init_service(mount.on(NtexApp::new())).await;
        let before = factory_runs();
        for _ in 0..2 {
            let response = test::call_service(&app, bodiless_post(Counted::PATH)).await;
            let _ = test::read_body(response).await;
        }
        runs.push((mount, factory_runs() - before));
    }
    runs
}

/// What a call of the path of [`CountedGet`] shows.
#[derive(Debug, PartialEq)]
struct CallOfGet {
    /// The status of the answer.
    status: u16,
    /// The `Allow` lines of the answer.
    allow: Vec<String>,
    /// The runs of [`CountedGet`] during the call.
    runs: usize,
}

/// The [`CallOfGet`] of a call of the path of [`CountedGet`] with `method`
/// on each mount of [`Mount::ALL`], each from an application of its own.
async fn runs_of_the_function_of_get(method: &'static str) -> Vec<(Mount, CallOfGet)> {
    let mut answers = Vec::new();
    for mount in Mount::ALL {
        let spec = RequestSpec {
            uri: CountedGet::PATH.into(),
            method,
            body: String::new(),
            ..Default::default()
        };
        let before = get_runs();
        let answer = response(spec, mount).await;
        let allow = answer
            .head
            .values("allow")
            .into_iter()
            .map(|line| String::from_utf8_lossy(line).into_owned())
            .collect();
        answers.push((
            mount,
            CallOfGet {
                status: answer.head.status,
                allow,
                runs: get_runs() - before,
            },
        ));
    }
    answers
}

/// What one HTTP/1.1 connection to the route of `handle_server_fns` carried
/// for `HEAD` of the path of [`CountedGet`] and then for `GET` of it: the
/// status, the `Allow` lines and the body of each response, with the runs of
/// [`CountedGet`] from the start up to that response.
#[derive(Debug, PartialEq)]
struct HeadThenGet {
    head: OnTheConnection,
    get: OnTheConnection,
}

/// A response that the connection of [`HeadThenGet`] carried.
#[derive(Debug, PartialEq)]
struct OnTheConnection {
    /// The status of the response.
    status: u16,
    /// The `Allow` lines of the response.
    allow: Vec<String>,
    /// The body of the response.
    body: wire::Body,
    /// The runs of [`CountedGet`] from the start up to the response.
    runs: usize,
}

/// [`HeadThenGet`] of a connection that sends `GET` once the response to
/// `HEAD` arrived.
async fn head_then_get_of_the_function_of_get() -> HeadThenGet {
    let mut peer = wire::MemoryPeer::serve(Mount::CatchAll.on(NtexApp::new())).await;
    let start = get_runs();
    let mut read = Vec::new();
    for call in [
        Call::head(CountedGet::PATH).header("host", "example.test"),
        Call::get(CountedGet::PATH).header("host", "example.test"),
    ] {
        peer.send(&wire::request(
            &call,
            wire::Version::Http11,
            wire::Framing::ContentLength,
        ));
        let answer = peer.response(&call).await;
        let allow = answer
            .head
            .values("allow")
            .into_iter()
            .map(|line| String::from_utf8_lossy(line).into_owned())
            .collect();
        read.push(OnTheConnection {
            status: answer.head.status,
            allow,
            body: answer.body,
            runs: get_runs() - start,
        });
    }
    let [head, get] = <[_; 2]>::try_from(read).expect("two calls give two responses");
    HeadThenGet { head, get }
}

/// The status of the response to a `POST` of the path of [`Counted`], sent
/// over HTTP/1.1 to the route of `handle_server_fns` without a body and with
/// `value` as its `Content-Length`, and the runs of the middleware factory
/// of [`Counted`] up to that response.
async fn answer_to_a_declared_length(value: &'static str) -> (u16, usize) {
    let app = Mount::CatchAll.on(NtexApp::new());
    let call = Call::post(Counted::PATH)
        .header("host", "example.test")
        .header("content-type", "application/x-www-form-urlencoded");
    let before = factory_runs();
    let mut peer = wire::MemoryPeer::serve(app).await;
    let mut bytes = wire::request(&call, wire::Version::Http11, wire::Framing::ContentLength);
    // The empty line that ends the head comes after the declared length.
    bytes.truncate(bytes.len() - b"\r\n".len());
    bytes.extend(format!("content-length: {value}\r\n\r\n").bytes());
    peer.send(&bytes);
    let status = peer.response(&call).await.head.status;
    (status, factory_runs() - before)
}

/// What a call of [`Watched`] over HTTP/2 shows.
#[derive(Clone, Debug, PartialEq)]
struct OverHttp2 {
    /// The status, the `Content-Type` and the body of the response; `None`
    /// when the stream ended before a response head.
    answer: Option<(u16, Option<String>, String)>,
    /// How the stream of the call ended for the client.
    end: StreamEnd,
    /// The chunks of the body that the stream refused to take.
    unsent: usize,
    /// The runs of [`WatchedRuns`] during the call.
    runs: WatchedRuns,
    /// Whether a later call on the same connection got a response head.
    next_call_answered: bool,
}

/// A call of [`Watched`] with `method`, a `content-length` of each value of
/// `declared` and the DATA frames `body`, sent over HTTP/2 to
/// [`application`] of a payload limit of 64 bytes and of each way of `ways`,
/// each over a connection of its own.
async fn watched_over_http_2(
    method: &'static str,
    declared: &'static [&'static str],
    body: Vec<String>,
    ways: &'static [Registration],
) -> Vec<(Registration, OverHttp2)> {
    let mut call = Call {
        method,
        target: Watched::PATH.to_owned(),
        ..Call::default()
    }
    .header("content-type", "application/x-www-form-urlencoded")
    .header("accept", "application/json");
    for value in declared {
        call = call.header("content-length", *value);
    }
    let call = call.body(body);
    let mut answers = Vec::new();
    for &registration in ways {
        let peer = H2Peer::connector(ntex::SharedCfg::default(), application(64, registration))();
        let before = WATCHED_RUNS.with(std::cell::Cell::get);
        let exchange = peer.exchange(&call).await;
        support::runtime::settle().await;
        // Touches no counter; its response head shows that the connection
        // still serves calls, and it orders the read of the counters after
        // what the server did on the stream of the call.
        let next_call_answered = peer.exchange(&Call::get("/missing")).await.head.is_some();
        let after = WATCHED_RUNS.with(std::cell::Cell::get);
        answers.push((
            registration,
            OverHttp2 {
                answer: exchange.head.map(|head| {
                    (
                        head.status,
                        head.field("content-type"),
                        String::from_utf8_lossy(&exchange.data).into_owned(),
                    )
                }),
                end: exchange.end,
                unsent: exchange.unsent,
                runs: after.since(before),
                next_call_answered,
            },
        ));
    }
    answers
}

/// `call` from each way of [`Registration::ALL`] over HTTP/2.
fn each_way_over_http_2(call: OverHttp2) -> Vec<(Registration, OverHttp2)> {
    Registration::ALL
        .into_iter()
        .map(|registration| (registration, call.clone()))
        .collect()
}

/// A call of [`Watched`] over HTTP/2 that ran with its middleware and
/// answered `length`.
fn ran_over_http_2(length: &str) -> OverHttp2 {
    OverHttp2 {
        answer: Some((200, Some("application/json".to_owned()), length.to_owned())),
        end: StreamEnd::Data,
        unsent: 0,
        runs: WatchedRuns {
            expression: 1,
            layer: 1,
            body: 1,
        },
        next_call_answered: true,
    }
}

/// A call of [`Watched`] over HTTP/2 whose middleware ran and whose
/// function had no arguments to read.
fn missing_arguments() -> OverHttp2 {
    OverHttp2 {
        answer: Some((
            500,
            Some("text/plain".to_owned()),
            "Args|missing field `name`".to_owned(),
        )),
        end: StreamEnd::Data,
        unsent: 0,
        runs: WatchedRuns {
            expression: 1,
            layer: 1,
            body: 0,
        },
        next_call_answered: true,
    }
}

/// A call of [`Watched`] over HTTP/2 that is refused as too large before
/// its middleware, with `unsent` chunks of its body not sent.
fn refused_over_http_2(unsent: usize) -> OverHttp2 {
    OverHttp2 {
        answer: Some((
            413,
            Some("text/plain; charset=utf-8".to_owned()),
            "payload exceeds limit of 64 bytes".to_owned(),
        )),
        end: StreamEnd::Data,
        unsent,
        runs: WatchedRuns {
            expression: 0,
            layer: 0,
            body: 0,
        },
        next_call_answered: true,
    }
}

/// A call of [`Watched`] over HTTP/2 whose function reads a body beyond the
/// limit, answered by a route of the adapter.
fn read_beyond_the_limit() -> OverHttp2 {
    OverHttp2 {
        runs: WatchedRuns {
            expression: 1,
            layer: 1,
            body: 0,
        },
        ..refused_over_http_2(0)
    }
}

/// A call of [`Watched`] over HTTP/2 whose stream is reset with
/// `PROTOCOL_ERROR` before any route runs, with `unsent` chunks of its body
/// not sent.
fn reset_before_the_route(unsent: usize) -> OverHttp2 {
    OverHttp2 {
        answer: None,
        end: StreamEnd::Reset(ntex_h2::frame::Reason::PROTOCOL_ERROR),
        unsent,
        runs: WatchedRuns {
            expression: 0,
            layer: 0,
            body: 0,
        },
        next_call_answered: true,
    }
}

/// A call of [`Watched`] over HTTP/2 whose stream is reset with
/// `PROTOCOL_ERROR` after its middleware ran.
fn reset_after_the_middleware() -> OverHttp2 {
    OverHttp2 {
        runs: WatchedRuns {
            expression: 1,
            layer: 1,
            body: 0,
        },
        ..reset_before_the_route(0)
    }
}

/// A call of [`Watched`] over HTTP/2 with another method than `POST`,
/// answered by a route of the adapter while its body is not sent.
fn wrong_method_over_http_2() -> OverHttp2 {
    OverHttp2 {
        answer: Some((
            405,
            None,
            "Server function at route /api/watched does not accept method PUT.".to_owned(),
        )),
        end: StreamEnd::Data,
        unsent: 1,
        runs: WatchedRuns {
            expression: 0,
            layer: 0,
            body: 0,
        },
        next_call_answered: true,
    }
}

/// What a call of [`Counted`] without a request scope shows.
#[derive(Debug, PartialEq)]
struct CallWithoutAScope {
    /// The status of the answer.
    status: StatusCode,
    /// The runs of the middleware factory of [`Counted`] during the call.
    factory_runs: usize,
}

/// On a thread without an ntex System, the status of the answer of an
/// application on each mount to a call of [`Counted`] after the
/// `RequestScope` open while the application was built closed, with the runs
/// of the middleware factory of [`Counted`] during that call.
fn factory_runs_of_a_call_without_a_scope() -> Vec<(Mount, CallWithoutAScope)> {
    std::thread::spawn(|| {
        Mount::ALL
            .into_iter()
            .map(|mount| {
                let scope = crate::RequestScope::new();
                let app = futures::executor::block_on(test::init_service(mount.on(NtexApp::new())));
                drop(scope);
                let before = factory_runs();
                let status = futures::executor::block_on(async {
                    let response = test::call_service(&app, bodiless_post(Counted::PATH)).await;
                    let status = response.status();
                    let _ = test::read_body(response).await;
                    status
                });
                (
                    mount,
                    CallWithoutAScope {
                        status,
                        factory_runs: factory_runs() - before,
                    },
                )
            })
            .collect()
    })
    .join()
    .expect("the thread of the calls returns")
}

/// The number of a run of the `additional_context` of [`context_runs_of`],
/// from 1, which the callback provides as a context.
#[derive(Clone, Copy)]
struct RunOfTheContext(usize);

/// Answers the [`RunOfTheContext`] that the function sees, or 0 without one.
#[server(name = SeesTheContext, prefix = "/api", endpoint = "sees_the_context", server = crate::NtexServerFnBackend)]
async fn sees_the_context(name: String) -> Result<usize, ServerFnError> {
    let _ = name;
    Ok(use_context::<RunOfTheContext>().map_or(0, |run| run.0))
}

/// A registration of the route of server functions with an
/// `additional_context`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WithContext {
    /// The route of `handle_server_fns_with_context` at `/api/{tail}*`.
    CatchAll,
    /// The routes that `LeptosRoutes::leptos_routes_with_context` registers
    /// on the `App` for the path of each function.
    PerPath,
}

impl WithContext {
    /// Each registration.
    const ALL: [Self; 2] = [Self::CatchAll, Self::PerPath];
}

/// What a call of [`context_runs_of`] came to.
#[derive(Clone, Debug, PartialEq)]
struct ContextOutcome {
    /// What the answer shows of who answered it.
    answered: Answered,
    /// The runs of the callback during the call.
    runs: usize,
    /// The number that the answer of a status 200 holds.
    seen: Option<usize>,
}

/// The outcome of each of `calls`, sent in order to one application with the
/// payload limit `limit` whose route of server functions `registration`
/// registers with a callback that counts its runs and provides the number of
/// each as a [`RunOfTheContext`]. The runs of a call are counted from its
/// start to the end of the body of its answer; `scope_of_the_build` is
/// dropped after the build, before the first call.
async fn context_runs_of(
    calls: Vec<Call>,
    limit: usize,
    registration: WithContext,
    scope_of_the_build: Option<crate::RequestScope>,
) -> Vec<ContextOutcome> {
    use crate::LeptosRoutes;
    use std::sync::atomic::{AtomicUsize, Ordering};
    let runs = std::sync::Arc::new(AtomicUsize::new(0));
    let callback = {
        let runs = runs.clone();
        move || provide_context(RunOfTheContext(runs.fetch_add(1, Ordering::SeqCst) + 1))
    };
    let app = NtexApp::new().with_config(
        ntex::web::WebAppConfig::new()
            .set_value(crate::LeptosServerFnConfig::new().with_payload_limit(limit)),
    );
    let app = match registration {
        WithContext::CatchAll => app.route(
            "/api/{tail}*",
            crate::handle_server_fns_with_context(callback),
        ),
        WithContext::PerPath => app.leptos_routes_with_context(Vec::new(), callback, || ()),
    };
    let app = test::init_service(app.default_service(applications_default_service())).await;
    drop(scope_of_the_build);
    let mut outcomes = Vec::new();
    for call in calls {
        let before = runs.load(Ordering::SeqCst);
        let answer = support::http::call(&app, call).await;
        let seen = (answer.head.status == 200)
            .then(|| String::from_utf8_lossy(&answer.body).parse().ok())
            .flatten();
        outcomes.push(ContextOutcome {
            answered: Answered::of(&answer.head),
            runs: runs.load(Ordering::SeqCst) - before,
            seen,
        });
    }
    outcomes
}

/// The calls of [`context_runs_of`] for the call of `spec`: that call, a
/// dispatched `POST` of [`SeesTheContext`], and that call again.
fn calls_around_a_dispatched_one(spec: &RequestSpec) -> Vec<Call> {
    let dispatched = RequestSpec {
        uri: SeesTheContext::PATH.into(),
        ..Default::default()
    };
    vec![spec.clone().call(), dispatched.call(), spec.clone().call()]
}

/// [`context_runs_of`] [`calls_around_a_dispatched_one`] of `spec` under the
/// limit of `spec`, on each registration of `registrations`, each from an
/// application of its own.
async fn context_runs_on(
    spec: RequestSpec,
    registrations: &[WithContext],
) -> Vec<(WithContext, Vec<ContextOutcome>)> {
    let mut runs = Vec::new();
    for registration in registrations {
        let calls = calls_around_a_dispatched_one(&spec);
        runs.push((
            *registration,
            context_runs_of(calls, spec.limit, *registration, None).await,
        ));
    }
    runs
}

/// On a thread without an ntex System, [`context_runs_of`] three `POST`s of
/// [`SeesTheContext`] without a body on each registration, after the
/// `RequestScope` open while the application was built closed.
fn context_runs_of_a_call_without_a_scope() -> Vec<(WithContext, Vec<ContextOutcome>)> {
    support::blocking::bounded("the calls without a request scope", || {
        WithContext::ALL
            .into_iter()
            .map(|registration| {
                let spec = RequestSpec {
                    uri: SeesTheContext::PATH.into(),
                    body: String::new(),
                    ..Default::default()
                };
                let calls = vec![spec.clone().call(), spec.clone().call(), spec.call()];
                let scope = Some(crate::RequestScope::new());
                let runs = futures::executor::block_on(context_runs_of(
                    calls,
                    crate::DEFAULT_PAYLOAD_LIMIT,
                    registration,
                    scope,
                ));
                (registration, runs)
            })
            .collect()
    })
}

/// A call that the route dispatched, whose function saw the run `run` of
/// the callback.
fn seeing_the_run(run: usize) -> ContextOutcome {
    ContextOutcome {
        answered: answered_by_the_function(),
        runs: 1,
        seen: Some(run),
    }
}

/// A call refused with `answered` without a run of the callback.
fn refused_without_a_run(answered: Answered) -> ContextOutcome {
    ContextOutcome {
        answered,
        runs: 0,
        seen: None,
    }
}

/// `outcomes` on each registration of [`WithContext::ALL`].
fn on_each_registration(outcomes: [ContextOutcome; 3]) -> Vec<(WithContext, Vec<ContextOutcome>)> {
    WithContext::ALL
        .into_iter()
        .map(|registration| (registration, outcomes.to_vec()))
        .collect()
}

/// What a call of `register_explicit` that follows the build of the
/// applications of [`answers_after_a_late_registration`] does to the
/// registry, by the entry that it writes and the entry of its path.
#[derive(Clone, Copy, Debug)]
enum LateRegistration {
    /// [`Replacement`] replaces [`Replaceable`], the function of `POST` at a
    /// path that has a function.
    ReplacesTheFunctionOfAMethod,
    /// [`GainedGet`] adds `GET` to the path of [`GainsAMethod`], whose function
    /// takes `POST`.
    AddsAMethodToAPath,
    /// [`RegisteredLate`] adds a path that had no function.
    AddsAPath,
}

/// The answers, on each mount, to a call of the function of a late
/// registration and to a `PUT` at its path, before that registration and
/// after it.
#[derive(Debug)]
struct LateAnswers {
    called_before: Vec<(Mount, Snapshot)>,
    put_before: Vec<(Mount, Snapshot)>,
    called_after: Vec<(Mount, Snapshot)>,
    put_after: Vec<(Mount, Snapshot)>,
}

/// The answers of `app` to a call of `method` at `path` and to a `PUT` at
/// `path`.
async fn late_answers<E: std::fmt::Debug + 'static>(
    app: &ntex::service::Pipeline<ntex::http::Request, ntex::http::Response, E>,
    path: &str,
    method: &'static str,
) -> (Snapshot, Snapshot) {
    let call = Call {
        method,
        target: path.to_owned(),
        ..Call::default()
    }
    .header("content-type", "application/x-www-form-urlencoded")
    .header("accept", "application/json");
    let called = support::http::call(app, call).await;
    let put = Call {
        method: "PUT",
        target: path.to_owned(),
        ..Call::default()
    };
    (called, support::http::call(app, put).await)
}

/// The answers, on each mount, of an application built before the one call
/// of `register_explicit` that `late` names: before that call and after it.
/// The applications of all mounts are built before that call, since a method
/// that the call adds stays in the registry for the rest of the process.
async fn answers_after_a_late_registration(late: LateRegistration) -> LateAnswers {
    let mut apps = Vec::new();
    for mount in Mount::ALL {
        apps.push((mount, test::init_service(mount.on(NtexApp::new())).await));
    }
    let (path, method) = match late {
        LateRegistration::ReplacesTheFunctionOfAMethod => (Replaceable::PATH, "POST"),
        LateRegistration::AddsAMethodToAPath => (GainedGet::PATH, "GET"),
        LateRegistration::AddsAPath => (RegisteredLate::PATH, "POST"),
    };
    let mut answers = LateAnswers {
        called_before: Vec::new(),
        put_before: Vec::new(),
        called_after: Vec::new(),
        put_after: Vec::new(),
    };
    for (mount, app) in &apps {
        let (called, put) = late_answers(app, path, method).await;
        answers.called_before.push((*mount, called));
        answers.put_before.push((*mount, put));
    }
    match late {
        LateRegistration::ReplacesTheFunctionOfAMethod => register_explicit::<Replacement>(),
        LateRegistration::AddsAMethodToAPath => register_explicit::<GainedGet>(),
        LateRegistration::AddsAPath => register_explicit::<RegisteredLate>(),
    }
    for (mount, app) in &apps {
        let (called, put) = late_answers(app, path, method).await;
        answers.called_after.push((*mount, called));
        answers.put_after.push((*mount, put));
    }
    answers
}

/// The answer to a call of [`EchoName`] under the prefix `/v1` of an
/// application whose `web::scope("/v1")` registers the routes of
/// `register_leptos_routes`.
async fn answer_inside_a_scope() -> Snapshot {
    let routes = crate::generate_route_list(UnitApp);
    let app = test::init_service(
        NtexApp::new()
            .service(ntex::web::scope("/v1").configure(move |cfg| {
                register_leptos_routes(cfg, routes, unit_shell);
            }))
            .default_service(applications_default_service()),
    )
    .await;
    let call = Call::post(format!("/v1{}", EchoName::PATH))
        .header("content-type", "application/x-www-form-urlencoded")
        .header("accept", "application/json")
        .body(["name=Bob"]);
    support::http::call(&app, call).await
}

/// Where a handler of the application in [`handled_alongside`] is
/// registered, and which request it is to answer.
#[derive(Clone, Copy, Debug)]
enum Alongside {
    /// `GET` at the path of [`EchoName`], whose function takes `POST`.
    TheSamePath,
    /// `OPTIONS` at the pattern `/api/{tail}*`, which matches the path of
    /// [`EchoName`].
    ATailPattern,
    /// `PUT` at the pattern `/api/{name}`, which matches the path of
    /// [`EchoName`].
    AParameterPattern,
}

/// The [`Answered`] of the answer of an application on each mount of
/// [`Mount::BY_PATH`] to the request of `alongside`, when the application
/// registers a handler of its own that answers [`APPLICATION_STATUS`] for
/// it, at the place `alongside` names, after the routes of the mount when
/// `after` holds, and before them otherwise. Before the routes, the handler
/// is registered only through the `ServiceConfig`, so the answer is that of
/// [`Mount::PerPathConfig`] alone.
async fn handled_alongside(alongside: Alongside, after: bool) -> Vec<(Mount, Answered)> {
    let (path, method) = match alongside {
        Alongside::TheSamePath => (EchoName::PATH, Method::GET),
        Alongside::ATailPattern => ("/api/{tail}*", Method::OPTIONS),
        Alongside::AParameterPattern => ("/api/{name}", Method::PUT),
    };
    let own = || {
        ntex::web::route().method(method.clone()).to(|| async {
            ntex::web::HttpResponse::builder(StatusCode::from_u16(APPLICATION_STATUS).unwrap())
                .build()
        })
    };
    let mounts: &[Mount] = if after {
        &Mount::BY_PATH
    } else {
        &[Mount::PerPathConfig]
    };
    let mut answers = Vec::new();
    for &mount in mounts {
        let app = if after {
            mount.on(NtexApp::new()).route(path, own())
        } else {
            // `LeptosRoutes` on an `App` takes no route registered before
            // it, so the routes go through the `ServiceConfig`.
            NtexApp::new()
                .configure(|cfg| {
                    cfg.route(path, own());
                    register_leptos_routes(cfg, crate::generate_route_list(UnitApp), unit_shell);
                })
                .default_service(applications_default_service())
        };
        let app = test::init_service(app).await;
        let request = test::TestRequest::with_uri(EchoName::PATH)
            .method(method.clone())
            .to_request();
        let response = test::call_service(&app, request).await;
        let answered = Answered {
            status: response.status().as_u16(),
            allow: support::http::field(response.headers(), header::ALLOW),
            cache_control: support::http::field(response.headers(), header::CACHE_CONTROL),
        };
        answers.push((mount, answered));
        let _ = test::read_body(response).await;
    }
    answers
}

pub(super) const MISSING_DIAGNOSTIC: &str = "Could not find a server function at the route /api/does_not_exist. \n\nIt's likely that either\n1. The API prefix you specify in the `#[server]` macro doesn't match the prefix at which your server function handler is mounted, or\n2. You are on a platform that doesn't support automatic server function registration and you need to call register_explicit() on the server function type, somewhere in your `main` function.";

// A call of a server function over HTTP, for the HTTP client of the
// function: the tree goes by the mount, the methods of the path and of the
// request, the length, the chunks, the reading and a failure of the body,
// the answer of the chain and the form redirect. The blocks `redirect_options`,
// `registered_service_lookup`, `a_middleware_factory`,
// `the_additional_context_of_a_call_of_a_server_function` and
// `the_additional_context_of_a_call_without_a_request_scope` describe other
// subjects.
lets_expect! {
    expect(support::runtime::run(move || on_every_mount_answer(spec))) as server_function_dispatch {
        let method = "POST";
        let spec = RequestSpec { method, ..Default::default() };
        to dispatch_post { on_every_mount(have_status(200)), on_every_mount(have_body("\"Hello, Alice\"")) }
        when registered_function_uses_get {
            let method = "GET";
            let spec = RequestSpec { uri: format!("{}?name=Carol", EchoNameGet::PATH), method, body: String::new(), ..Default::default() };
            to dispatch_query { on_every_mount(have_status(200)), on_every_mount(have_body("\"Hello, Carol\"")) }
            // HEAD: `a_call_of_the_path_of_a_function_of_get`.
            when method_is_wrong {
                let method = "POST";
                to report_allowed_method { on_every_mount(have_status(405)), on_every_mount(have_header("allow", Some("GET"))), on_every_mount(omit("Hello, Carol")) }
            }
        }
        when method_is_wrong {
            let method = "GET";
            to report_allowed_method { on_every_mount(have_status(405)), on_every_mount(have_header("allow", Some("POST"))) }
            when the_method_is_head {
                let method = "HEAD";
                to report_allowed_method { on_every_mount(have_status(405)), on_every_mount(have_header("allow", Some("POST"))) }
            }
            when the_method_is_put {
                let method = "PUT";
                to report_allowed_method { on_every_mount(have_status(405)), on_every_mount(have_header("allow", Some("POST"))) }
            }
            when the_method_is_delete {
                let method = "DELETE";
                to report_allowed_method { on_every_mount(have_status(405)), on_every_mount(have_header("allow", Some("POST"))) }
            }
            when the_method_is_patch {
                let method = "PATCH";
                to report_allowed_method { on_every_mount(have_status(405)), on_every_mount(have_header("allow", Some("POST"))) }
            }
            when the_method_is_options {
                let method = "OPTIONS";
                to report_allowed_method { on_every_mount(have_status(405)), on_every_mount(have_header("allow", Some("POST"))) }
            }
            when the_method_is_trace {
                let method = "TRACE";
                to report_allowed_method { on_every_mount(have_status(405)), on_every_mount(have_header("allow", Some("POST"))) }
            }
            when the_method_is_connect {
                let method = "CONNECT";
                to report_allowed_method { on_every_mount(have_status(405)), on_every_mount(have_header("allow", Some("POST"))) }
            }
            when the_method_is_an_extension_method {
                let method = "PURGE";
                to report_allowed_method { on_every_mount(have_status(405)), on_every_mount(have_header("allow", Some("POST"))) }
            }
        }
    }
    expect(support::runtime::run(move || answers_on_applications(RequestSpec { uri: "/api/does_not_exist".into(), ..Default::default() }, mounts, default))) as a_call_of_a_path_without_a_function {
        let mounts: &'static [Mount] = &[Mount::CatchAll];
        let default = ApplicationDefault::OfItsOwn;
        to explain_missing_registration { on_every_mount(have_status(400)), on_every_mount(have_body(MISSING_DIAGNOSTIC)) }
        // No route of a mount by path takes such a path, so the default
        // service of the application answers it.
        when the_mount_registers_a_route_for_the_path_of_each_function {
            let mounts: &'static [Mount] = &Mount::BY_PATH;
            to reach_the_default_service_of_the_application { on_every_mount(have_status(DEFAULT_SERVICE_STATUS)), on_every_mount(have_body(DEFAULT_SERVICE_BODY)) }
            // The default service of an application without one of its
            // own answers a path that no route of the application takes
            // with an empty 404; a refusal of the adapter would carry
            // `Cache-Control: no-store`.
            when the_application_has_no_default_service {
                let default = ApplicationDefault::OfNtex;
                to is_answered_by_ntex_with_an_empty_404 { on_every_mount(have_status(404)), on_every_mount(have_body("")), on_every_mount(have_header("cache-control", None)) }
            }
        }
    }
    // Who answers a request under the prefix of the server functions, by
    // what serves them: the route of the adapter answers the path and the
    // methods of its functions; the default service of the application, or
    // its handler, answers the rest.
    expect(support::runtime::run(answers_by_what_serves_the_functions)) as the_answer_to_each_request_by_what_serves_the_functions {
        to is_that_of_the_adapter_or_of_the_application {
            equal(vec![
                (Registration::Mounted(Mount::CatchAll), AnswerOfEach { the_function: answered_by_the_function(), a_function_of_get: answered_by_the_function(), a_path_without_a_function: refused_as_no_function(), another_method: refused_as_another_method() }),
                (Registration::Mounted(Mount::PerPathConfig), AnswerOfEach { the_function: answered_by_the_function(), a_function_of_get: answered_by_the_function(), a_path_without_a_function: answered_by_the_default_service(), another_method: refused_as_another_method() }),
                (Registration::Mounted(Mount::PerPathApp), AnswerOfEach { the_function: answered_by_the_function(), a_function_of_get: answered_by_the_function(), a_path_without_a_function: answered_by_the_default_service(), another_method: refused_as_another_method() }),
                (Registration::OwnHandler, AnswerOfEach { the_function: answered_by_the_function(), a_function_of_get: answered_by_the_function(), a_path_without_a_function: answered_by_the_handler_of_the_application(), another_method: answered_by_the_handler_of_the_application() }),
            ])
        }
    }
    // A refusal of a call that no function takes, for the HTTP client that
    // sent a body with it: the route takes the body within the payload limit
    // before it answers, and not beyond that limit.
    expect(support::runtime::run(move || unused_body_on(case, length, flag, mounts))) as unused_request_body {
        let case = UnusedBody::UnknownEndpoint;
        // On a mount by path no route takes a path without a function: the
        // default service of the application answers it
        // (`a_call_of_a_path_without_a_function`).
        let mounts: &'static [Mount] = &[Mount::CatchAll];
        let length = BodyLength::Below;
        let flag = UpgradeFlag::Clear;
        to is_consumed_before_the_rejection { equal(vec![(Mount::CatchAll, (refused_as_no_function(), Taken::whole(2)))]) }
        when the_body_is_exactly_the_limit {
            let length = BodyLength::AtTheLimit;
            to is_consumed_before_the_rejection { equal(vec![(Mount::CatchAll, (refused_as_no_function(), Taken::whole(4)))]) }
        }
        when the_body_exceeds_the_limit {
            let length = BodyLength::Beyond;
            to is_abandoned_at_the_limit { equal(vec![(Mount::CatchAll, (refused_as_no_function(), Taken::left_after(5)))]) }
        }
        when its_declared_length_exceeds_the_limit {
            let length = BodyLength::DeclaredBeyond;
            to is_refused_as_too_large_without_reading_it { equal(vec![(Mount::CatchAll, (refused_as_beyond_the_limit(), Taken::NOTHING))]) }
        }
        when the_request_carries_the_connection {
            let flag = UpgradeFlag::Set;
            to is_answered_without_reading_the_body { equal(vec![(Mount::CatchAll, (refused_as_no_function(), Taken::NOTHING))]) }
            when its_declared_length_exceeds_the_limit {
                let length = BodyLength::DeclaredBeyond;
                to is_refused_as_too_large_without_reading_it { equal(vec![(Mount::CatchAll, (refused_as_beyond_the_limit(), Taken::NOTHING))]) }
            }
        }
        when the_path_is_that_of_a_function_of_another_method {
            let case = UnusedBody::WrongMethod;
            let mounts: &'static [Mount] = &Mount::ALL;
            to is_consumed_before_the_rejection_on_every_mount {
                equal(vec![
                    (Mount::CatchAll, (refused_as_another_method(), Taken::whole(2))),
                    (Mount::PerPathConfig, (refused_as_another_method(), Taken::whole(2))),
                    (Mount::PerPathApp, (refused_as_another_method(), Taken::whole(2))),
                ])
            }
            when the_body_is_exactly_the_limit {
                let length = BodyLength::AtTheLimit;
                to is_consumed_before_the_rejection_on_every_mount {
                    equal(vec![
                        (Mount::CatchAll, (refused_as_another_method(), Taken::whole(4))),
                        (Mount::PerPathConfig, (refused_as_another_method(), Taken::whole(4))),
                        (Mount::PerPathApp, (refused_as_another_method(), Taken::whole(4))),
                    ])
                }
            }
            when the_body_exceeds_the_limit {
                let length = BodyLength::Beyond;
                to is_abandoned_at_the_limit_on_every_mount {
                    equal(vec![
                        (Mount::CatchAll, (refused_as_another_method(), Taken::left_after(5))),
                        (Mount::PerPathConfig, (refused_as_another_method(), Taken::left_after(5))),
                        (Mount::PerPathApp, (refused_as_another_method(), Taken::left_after(5))),
                    ])
                }
            }
            when its_declared_length_exceeds_the_limit {
                let length = BodyLength::DeclaredBeyond;
                to is_refused_as_too_large_without_reading_it_on_every_mount {
                    equal(vec![
                        (Mount::CatchAll, (refused_as_beyond_the_limit(), Taken::NOTHING)),
                        (Mount::PerPathConfig, (refused_as_beyond_the_limit(), Taken::NOTHING)),
                        (Mount::PerPathApp, (refused_as_beyond_the_limit(), Taken::NOTHING)),
                    ])
                }
            }
            when the_request_carries_the_connection {
                let flag = UpgradeFlag::Set;
                // A declared length beyond the limit is not opened here: its
                // pairs with the method and with the upgrade flag each have a
                // leaf above.
                to is_answered_without_reading_the_body_on_every_mount {
                    equal(vec![
                        (Mount::CatchAll, (refused_as_another_method(), Taken::NOTHING)),
                        (Mount::PerPathConfig, (refused_as_another_method(), Taken::NOTHING)),
                        (Mount::PerPathApp, (refused_as_another_method(), Taken::NOTHING)),
                    ])
                }
            }
        }
    }
    expect(support::runtime::run(move || on_every_mount_answer(RequestSpec { uri: TwoMethodsGet::PATH.into(), method, body: String::new(), ..Default::default() }))) as a_call_of_a_path_of_two_functions {
        let method = "GET";
        to is_answered_by_the_function_of_get { on_every_mount(have_status(200)), on_every_mount(have_body("\"get\"")) }
        when the_method_is_post {
            let method = "POST";
            to is_answered_by_the_function_of_post { on_every_mount(have_status(200)), on_every_mount(have_body("\"post\"")) }
        }
        when the_method_is_put {
            let method = "PUT";
            to is_answered_405_with_both_methods_on_every_mount {
                on_every_mount(have_status(405)),
                on_every_mount(have_header_members("allow", &["GET", "POST"]))
            }
        }
    }
    // A request to the path of a function of GET, for the client of that
    // path: only GET runs the function, and another method, HEAD included,
    // learns that the path takes GET alone.
    expect(support::runtime::run(move || runs_of_the_function_of_get(method))) as a_call_of_the_path_of_a_function_of_get {
        let method = "GET";
        to runs_the_function_once_on_every_mount {
            equal(vec![
                (Mount::CatchAll, CallOfGet { status: 200, allow: Vec::new(), runs: 1 }),
                (Mount::PerPathConfig, CallOfGet { status: 200, allow: Vec::new(), runs: 1 }),
                (Mount::PerPathApp, CallOfGet { status: 200, allow: Vec::new(), runs: 1 }),
            ])
        }
        when the_method_is_head {
            let method = "HEAD";
            to is_answered_405_with_get_without_running_the_function_on_every_mount {
                equal(vec![
                    (Mount::CatchAll, CallOfGet { status: 405, allow: vec!["GET".to_owned()], runs: 0 }),
                    (Mount::PerPathConfig, CallOfGet { status: 405, allow: vec!["GET".to_owned()], runs: 0 }),
                    (Mount::PerPathApp, CallOfGet { status: 405, allow: vec!["GET".to_owned()], runs: 0 }),
                ])
            }
        }
        when the_method_is_post {
            let method = "POST";
            to is_answered_405_with_get_without_running_the_function_on_every_mount {
                equal(vec![
                    (Mount::CatchAll, CallOfGet { status: 405, allow: vec!["GET".to_owned()], runs: 0 }),
                    (Mount::PerPathConfig, CallOfGet { status: 405, allow: vec!["GET".to_owned()], runs: 0 }),
                    (Mount::PerPathApp, CallOfGet { status: 405, allow: vec!["GET".to_owned()], runs: 0 }),
                ])
            }
        }
    }
    // On the wire, through the catch-all route alone: ntex frames the answer
    // to HEAD after the handler answered, whichever mount routed the request.
    expect(support::runtime::run(head_then_get_of_the_function_of_get)) as head_and_then_get_of_the_path_of_a_function_of_get_on_one_connection {
        to answers_head_405_without_content_and_then_runs_the_function_for_get {
            equal(HeadThenGet {
                head: OnTheConnection { status: 405, allow: vec!["GET".to_owned()], body: wire::Body::Forbidden, runs: 0 },
                get: OnTheConnection { status: 200, allow: Vec::new(), body: wire::Body::Complete(b"\"ran\"".to_vec()), runs: 1 },
            })
        }
    }
    // A `Content-Length` that is not a number within the range of `u64`. The
    // HTTP/1 service of ntex answers it with 400 before any route (RFC 9112
    // §6.3).
    expect(support::runtime::run(move || answer_to_a_declared_length(value))) as a_call_of_a_server_function_whose_declared_length_is_unreadable {
        let value = "abc";
        to is_answered_400_without_running_the_function { equal((400, 0)) }
        when the_length_is_a_number_beyond_u64 {
            let value = "99999999999999999999999999";
            to is_answered_400_without_running_the_function { equal((400, 0)) }
        }
        when the_length_is_empty {
            let value = "";
            to is_answered_400_without_running_the_function { equal((400, 0)) }
        }
    }
    expect(support::runtime::run(factory_runs_for_two_calls)) as a_middleware_factory {
        to runs_for_every_request_on_every_mount {
            equal(vec![(Mount::CatchAll, 2), (Mount::PerPathConfig, 2), (Mount::PerPathApp, 2)])
        }
    }
    expect(factory_runs_of_a_call_without_a_scope()) as a_call_without_a_request_scope {
        to is_answered_500_without_running_the_middleware_factory_on_every_mount {
            equal(vec![
                (Mount::CatchAll, CallWithoutAScope { status: StatusCode::INTERNAL_SERVER_ERROR, factory_runs: 0 }),
                (Mount::PerPathConfig, CallWithoutAScope { status: StatusCode::INTERNAL_SERVER_ERROR, factory_runs: 0 }),
                (Mount::PerPathApp, CallWithoutAScope { status: StatusCode::INTERNAL_SERVER_ERROR, factory_runs: 0 }),
            ])
        }
    }
    // The callback of the application runs for a call that the route
    // dispatches to the service of a function, before the function, and not
    // for a call that it answers before. One application answers the call of
    // the leaf, a dispatched call of `SeesTheContext` and the call of the
    // leaf again.
    expect(support::runtime::run(move || context_runs_on(spec, registrations))) as the_additional_context_of_a_call_of_a_server_function {
        let registrations: &'static [WithContext] = &WithContext::ALL;
        let uri: &'static str = SeesTheContext::PATH;
        let limit = 64;
        let spec = RequestSpec { uri: uri.into(), limit, ..Default::default() };
        to runs_once_before_the_function_for_each_dispatched_call {
            equal(on_each_registration([seeing_the_run(1), seeing_the_run(2), seeing_the_run(3)]))
        }
        when the_body_exceeds_the_payload_limit_without_a_declared_length {
            let spec = RequestSpec { uri: uri.into(), limit, ..payload_spec(false, 65, limit, &[]) };
            to runs_once_before_the_function_for_each_dispatched_call {
                equal(on_each_registration([
                    ContextOutcome { answered: refused_as_beyond_the_limit(), runs: 1, seen: None },
                    seeing_the_run(2),
                    ContextOutcome { answered: refused_as_beyond_the_limit(), runs: 1, seen: None },
                ]))
            }
        }
        when the_declared_length_of_the_body_exceeds_the_payload_limit {
            let spec = RequestSpec { uri: uri.into(), limit, declared: vec!["65"], ..Default::default() };
            to does_not_run_for_the_refused_calls_and_runs_for_the_dispatched_call_between_them {
                equal(on_each_registration([
                    refused_without_a_run(refused_as_beyond_the_limit()),
                    seeing_the_run(1),
                    refused_without_a_run(refused_as_beyond_the_limit()),
                ]))
            }
        }
        when no_function_takes_the_method {
            let spec = RequestSpec { uri: uri.into(), limit, method: "GET", ..Default::default() };
            to does_not_run_for_the_refused_calls_and_runs_for_the_dispatched_call_between_them {
                equal(on_each_registration([
                    refused_without_a_run(refused_as_another_method()),
                    seeing_the_run(1),
                    refused_without_a_run(refused_as_another_method()),
                ]))
            }
        }
        when no_function_is_at_the_path {
            // A registration by path has no route at such a path.
            let registrations: &'static [WithContext] = &[WithContext::CatchAll];
            let uri: &'static str = "/api/does_not_exist";
            to does_not_run_for_the_refused_calls_and_runs_for_the_dispatched_call_between_them {
                equal(vec![(
                    WithContext::CatchAll,
                    vec![
                        refused_without_a_run(refused_as_no_function()),
                        seeing_the_run(1),
                        refused_without_a_run(refused_as_no_function()),
                    ],
                )])
            }
        }
        // A panic of a middleware of the function as its service is built is
        // answered before the callback as well; the specification of the
        // panic boundary describes it.
    }
    expect(context_runs_of_a_call_without_a_scope()) as the_additional_context_of_a_call_without_a_request_scope {
        to does_not_run_on_either_registration {
            equal(on_each_registration([
                refused_without_a_run(refused_for_the_missing_scope()),
                refused_without_a_run(refused_for_the_missing_scope()),
                refused_without_a_run(refused_for_the_missing_scope()),
            ]))
        }
    }
    expect(support::runtime::run(move || answers_after_a_late_registration(late))) as a_function_registered_after_the_build {
        let late = LateRegistration::ReplacesTheFunctionOfAMethod;
        to is_the_function_that_answers_on_every_mount {
            have(&called_before) { on_every_mount(have_status(200)), on_every_mount(have_body("\"registered first\"")) },
            have(&put_before) { on_every_mount(have_status(405)), on_every_mount(have_header_members("allow", &["POST"])) },
            have(&called_after) { on_every_mount(have_status(200)), on_every_mount(have_body("\"registered later\"")) },
            have(&put_after) { on_every_mount(have_status(405)), on_every_mount(have_header_members("allow", &["POST"])) }
        }
        when it_adds_a_method_to_the_path_of_a_function {
            let late = LateRegistration::AddsAMethodToAPath;
            to is_served_and_allowed_on_every_mount {
                have(&called_before) { on_every_mount(have_status(405)), on_every_mount(have_body("Server function at route /api/gains_a_method does not accept method GET.")) },
                have(&put_before) { on_every_mount(have_status(405)), on_every_mount(have_header_members("allow", &["POST"])) },
                have(&called_after) { on_every_mount(have_status(200)), on_every_mount(have_body("\"gained a method\"")) },
                have(&put_after) { on_every_mount(have_status(405)), on_every_mount(have_header_members("allow", &["GET", "POST"])) }
            }
        }
        when it_adds_a_path {
            let late = LateRegistration::AddsAPath;
            to is_served_by_the_catch_all_alone {
                have(&called_before) {
                    on_mounts(&[Mount::CatchAll], have_status(400)),
                    on_mounts(&[Mount::CatchAll], contain("Could not find a server function at the route /api/registered_late.")),
                    on_mounts(&Mount::BY_PATH, have_status(DEFAULT_SERVICE_STATUS)),
                    on_mounts(&Mount::BY_PATH, have_body(DEFAULT_SERVICE_BODY))
                },
                have(&put_before) {
                    on_mounts(&[Mount::CatchAll], have_status(400)),
                    on_mounts(&Mount::BY_PATH, have_status(DEFAULT_SERVICE_STATUS)),
                    on_mounts(&Mount::BY_PATH, have_body(DEFAULT_SERVICE_BODY)),
                    on_every_mount(have_header("allow", None))
                },
                have(&called_after) {
                    on_mounts(&[Mount::CatchAll], have_status(200)),
                    on_mounts(&[Mount::CatchAll], have_body("\"registered late\"")),
                    on_mounts(&Mount::BY_PATH, have_status(DEFAULT_SERVICE_STATUS)),
                    on_mounts(&Mount::BY_PATH, have_body(DEFAULT_SERVICE_BODY))
                },
                have(&put_after) {
                    on_mounts(&[Mount::CatchAll], have_status(405)),
                    on_mounts(&[Mount::CatchAll], have_header_members("allow", &["POST"])),
                    on_mounts(&Mount::BY_PATH, have_status(DEFAULT_SERVICE_STATUS)),
                    on_mounts(&Mount::BY_PATH, have_body(DEFAULT_SERVICE_BODY)),
                    on_mounts(&Mount::BY_PATH, have_header("allow", None))
                }
            }
        }
    }
    expect(support::runtime::run(answer_inside_a_scope)) as a_function_registered_by_path_inside_a_scope {
        to answer_under_the_prefix_of_the_scope { have_status(200), have_body("\"Hello, Bob\"") }
    }
    expect(support::runtime::run(move || handled_alongside(alongside, after))) as a_handler_of_the_application_for_another_method_of_the_path_of_a_function {
        let alongside = Alongside::TheSamePath;
        let after = true;
        to is_not_reached_when_registered_after_the_routes {
            equal(vec![(Mount::PerPathConfig, refused_as_another_method()), (Mount::PerPathApp, refused_as_another_method())])
        }
        when it_is_registered_before_the_routes {
            let after = false;
            to answers_its_request {
                equal(vec![(Mount::PerPathConfig, answered_by_the_handler_of_the_application())])
            }
        }
        when it_is_registered_at_a_tail_pattern {
            let alongside = Alongside::ATailPattern;
            to is_not_reached_when_registered_after_the_routes {
                equal(vec![(Mount::PerPathConfig, refused_as_another_method()), (Mount::PerPathApp, refused_as_another_method())])
            }
            when it_is_registered_before_the_routes {
                let after = false;
                to answers_its_request {
                    equal(vec![(Mount::PerPathConfig, answered_by_the_handler_of_the_application())])
                }
            }
        }
        when it_is_registered_at_a_parameter_pattern {
            let alongside = Alongside::AParameterPattern;
            to is_not_reached_when_registered_after_the_routes {
                equal(vec![(Mount::PerPathConfig, refused_as_another_method()), (Mount::PerPathApp, refused_as_another_method())])
            }
            when it_is_registered_before_the_routes {
                let after = false;
                to answers_its_request {
                    equal(vec![(Mount::PerPathConfig, answered_by_the_handler_of_the_application())])
                }
            }
        }
    }
    // The body of a call by its length, and by the length that it declares,
    // against the payload limit, by the way that the function reads it.
    expect(support::runtime::run(move || payload_answers(reading, name, length, limit, pieces, declared))) as a_payload_against_the_limit {
        let reading = Reading::Text;
        let name: Option<&'static str> = None;
        let length = 8usize;
        let limit = 32usize;
        let pieces: &'static [usize] = &[];
        let declared: Vec<&'static str> = Vec::new();
        to accept_small_body { on_every_mount(have_status(200)), on_every_mount(have_body("\"Hello, AAA\"")) }
        when size_equals_limit {
            let length = 32usize;
            to accept_inclusive_limit { on_every_mount(have_status(200)), on_every_mount(have_body("\"Hello, AAAAAAAAAAAAAAAAAAAAAAAAAAA\"")) }
            // The first chunk is `name=`, so only the chunks joined in order give the name.
            when it_arrives_in_several_chunks {
                let pieces: &'static [usize] = &[5, 20, 7];
                to accept_the_joined_body { on_every_mount(have_status(200)), on_every_mount(have_body("\"Hello, AAAAAAAAAAAAAAAAAAAAAAAAAAA\"")) }
            }
        }
        when size_is_one_above_limit {
            let length = 33usize;
            to reject_body { on_every_mount(have_status(413)), on_every_mount(have_body("payload exceeds limit of 32 bytes")) }
            // Each chunk is within the limit; the last, one byte long, takes the sum past it.
            when it_arrives_in_several_chunks {
                let pieces: &'static [usize] = &[16, 16, 1];
                to reject_the_accumulated_body { on_every_mount(have_status(413)) }
            }
        }
        when size_is_far_above_limit {
            let length = 105usize;
            to report_configured_limit { on_every_mount(have_status(413)), on_every_mount(have_body("payload exceeds limit of 32 bytes")) }
        }
        // A form of the same length that names someone: within the limit the
        // function answers with that name, and a declared length beyond the
        // limit alone refuses the same small form before its body is read.
        when the_form_names_bob {
            let name = Some("Bob");
            to accept_small_actual_body { on_every_mount(have_status(200)), on_every_mount(have_body("\"Hello, Bob\"")) }
            when declared_size_exceeds_limit {
                let declared = vec!["999999"];
                to reject_before_reading { on_every_mount(have_status(413)) }
            }
        }
        // The body is the 12 bytes of `ALICE_IN_CBOR`; the limit varies around them.
        when the_function_reads_it_as_bytes {
            let reading = Reading::Bytes;
            let length = 12usize;
            to accept_small_body { on_every_mount(have_status(200)), on_every_mount(have_body("\"Hello, Alice\"")) }
            when size_equals_limit {
                let limit = 12usize;
                to accept_inclusive_limit { on_every_mount(have_status(200)), on_every_mount(have_body("\"Hello, Alice\"")) }
                // The chunks follow the items of the map: its head, the key, the value.
                when it_arrives_in_several_chunks {
                    let pieces: &'static [usize] = &[1, 5, 6];
                    to accept_the_joined_body { on_every_mount(have_status(200)), on_every_mount(have_body("\"Hello, Alice\"")) }
                }
            }
            when size_is_one_above_limit {
                let limit = 11usize;
                to reject_body { on_every_mount(have_status(413)) }
                when it_arrives_in_several_chunks {
                    let pieces: &'static [usize] = &[1, 5, 6];
                    to reject_the_accumulated_body { on_every_mount(have_status(413)) }
                }
            }
        }
        when the_function_reads_it_as_a_stream {
            let reading = Reading::Stream;
            let limit = 16usize;
            to drain_all_bytes { on_every_mount(have_status(200)), on_every_mount(have_body("8")) }
            when size_equals_limit {
                let length = 16usize;
                to accept_inclusive_limit { on_every_mount(have_status(200)), on_every_mount(have_body("16")) }
                when it_arrives_in_several_chunks {
                    let pieces: &'static [usize] = &[6, 7, 3];
                    to drain_all_bytes { on_every_mount(have_status(200)), on_every_mount(have_body("16")) }
                }
            }
            when size_is_one_above_limit {
                let length = 17usize;
                to reject_before_response { on_every_mount(have_status(413)) }
                when it_arrives_in_several_chunks {
                    let pieces: &'static [usize] = &[6, 6, 5];
                    to reject_before_response { on_every_mount(have_status(413)) }
                }
            }
            when size_is_far_above_limit { let length = 100usize; to reject_before_response { on_every_mount(have_status(413)) } }
        }
        // The function would answer 200 with the number of bytes it read
        // before the failure: "0" for one chunk of 17 bytes, "12" for the
        // chunks 6, 6, 5.
        when the_function_reads_it_as_a_stream_and_answers_despite_the_failure {
            let reading = Reading::StreamWhoseFailureItIgnores;
            let length = 16usize;
            let limit = 16usize;
            // Without a failure the function makes no choice, so the arrival is not opened here.
            to answer_with_what_it_read { on_every_mount(have_status(200)), on_every_mount(have_body("16")) }
            when size_is_one_above_limit {
                let length = 17usize;
                to reject_before_response { on_every_mount(have_status(413)) }
                when it_arrives_in_several_chunks {
                    let pieces: &'static [usize] = &[6, 6, 5];
                    to reject_before_response { on_every_mount(have_status(413)) }
                }
            }
        }
    }
    // The first chunk is a whole body of its own, so a reader that took the
    // failure for the end would answer with the function.
    expect(support::runtime::run(move || answers_to_a_body_failing_after(uri, first))) as a_payload_that_fails_in_transit {
        let uri = EchoName::PATH;
        let first = "name=A";
        to is_answered_as_a_failed_call { on_every_mount(have_status(500)) }
        when a_function_reads_it_as_a_stream_and_answers_despite_the_failure {
            let uri = CountReadBytes::PATH;
            let first = "AAAAAA";
            to keeps_the_answer_of_the_function { on_every_mount(have_status(200)), on_every_mount(have_body("6")) }
        }
    }
    // The first `Content-Length` of a call, against a payload limit of 64
    // bytes, on each way of serving the function, the service of
    // `get_server_fn_service` that a handler of the application runs
    // included. The calls are made in process, so a value that the HTTP/1
    // service of ntex refuses on the wire reaches the handler.
    expect(support::runtime::run(move || watched_each_way(declared, body))) as a_call_of_a_server_function_by_its_declared_length {
        let declared = Vec::new();
        let body = "name=Alice".to_owned();
        to runs_the_middleware_and_the_function_on_every_way { equal(each_way_shows(ran_answering("5"))) }
        when the_declared_length_is_that_of_the_body {
            let declared = vec!["10"];
            to runs_the_middleware_and_the_function_on_every_way { equal(each_way_shows(ran_answering("5"))) }
        }
        when the_declared_length_equals_the_limit {
            let declared = vec!["64"];
            let body = format!("name={}", "A".repeat(59));
            to runs_the_middleware_and_the_function_on_every_way { equal(each_way_shows(ran_answering("59"))) }
        }
        when the_declared_length_exceeds_the_limit {
            let declared = vec!["65"];
            let body = String::new();
            to is_refused_as_too_large_before_the_middleware_and_the_function_on_every_way { equal(each_way_shows(refused_as_too_large())) }
        }
        when the_declared_length_is_empty {
            let declared = vec![""];
            let body = String::new();
            to is_refused_as_too_large_before_the_middleware_and_the_function_on_every_way { equal(each_way_shows(refused_as_too_large())) }
        }
        when the_declared_length_is_not_a_number {
            let declared = vec!["abc"];
            let body = String::new();
            to is_refused_as_too_large_before_the_middleware_and_the_function_on_every_way { equal(each_way_shows(refused_as_too_large())) }
        }
        when the_declared_length_is_a_number_beyond_u64 {
            let declared = vec!["99999999999999999999999999"];
            let body = String::new();
            to is_refused_as_too_large_before_the_middleware_and_the_function_on_every_way { equal(each_way_shows(refused_as_too_large())) }
        }
        when two_lengths_are_declared_and_the_first_exceeds_the_limit {
            let declared = vec!["65", "10"];
            to is_refused_as_too_large_before_the_middleware_and_the_function_on_every_way { equal(each_way_shows(refused_as_too_large())) }
        }
        when two_lengths_are_declared_and_the_second_exceeds_the_limit {
            let declared = vec!["10", "65"];
            to runs_the_middleware_and_the_function_on_every_way { equal(each_way_shows(ran_answering("5"))) }
        }
        when the_body_exceeds_the_limit_without_a_declared_length {
            let body = format!("name={}", "A".repeat(60));
            // The routes answer the overflow 413; the service returns the
            // error of the function, whose arguments it could not read.
            to fails_as_the_function_reads_the_body_after_the_middleware_ran {
                equal(vec![
                    (Registration::Mounted(Mount::CatchAll), WatchedCall { status: 413, content_type: Some("text/plain; charset=utf-8".to_owned()), cache_control: Some("no-store".to_owned()), body: "payload exceeds limit of 64 bytes".to_owned(), runs: WatchedRuns { expression: 1, layer: 1, body: 0 } }),
                    (Registration::Mounted(Mount::PerPathConfig), WatchedCall { status: 413, content_type: Some("text/plain; charset=utf-8".to_owned()), cache_control: Some("no-store".to_owned()), body: "payload exceeds limit of 64 bytes".to_owned(), runs: WatchedRuns { expression: 1, layer: 1, body: 0 } }),
                    (Registration::Mounted(Mount::PerPathApp), WatchedCall { status: 413, content_type: Some("text/plain; charset=utf-8".to_owned()), cache_control: Some("no-store".to_owned()), body: "payload exceeds limit of 64 bytes".to_owned(), runs: WatchedRuns { expression: 1, layer: 1, body: 0 } }),
                    (Registration::OwnHandler, WatchedCall { status: 500, content_type: Some("text/plain".to_owned()), cache_control: None, body: "Args|payload exceeds limit of 64 bytes".to_owned(), runs: WatchedRuns { expression: 1, layer: 1, body: 0 } }),
                ])
            }
        }
    }
    // A call over HTTP/2 through the HTTP/2 service of ntex, against a
    // payload limit of 64 bytes, on each way of serving the function. The
    // classes follow the rules that decide the call: ntex-h2 reads the
    // `content-length` of the HEADERS frame (a value that is empty, is not
    // digits or has more than 19 of them, a repeated one with another value,
    // or a number other than zero on HEADERS that end the stream, resets the
    // stream) and holds the DATA frames to it; ntex hands the route no body
    // when the HEADERS end the stream and the body of the stream otherwise;
    // the adapter refuses a declared length beyond the limit, and the
    // function refuses a body that it reads beyond the limit. ntex-h2 hands
    // over each DATA frame apart and keeps the rest of the declared length
    // from frame to frame, and the function counts what it read over all
    // frames. The stand sends each DATA frame after the server has acted on
    // what came before it.
    expect(support::runtime::run(move || watched_over_http_2(method, declared, body, ways))) as a_call_of_a_server_function_over_http_2 {
        let method = "POST";
        let declared: &'static [&'static str] = &[];
        let body = Vec::<String>::new();
        let ways: &'static [Registration] = &Registration::ALL;
        when its_headers_end_the_stream {
            to runs_the_middleware_and_answers_the_missing_arguments_on_every_way { equal(each_way_over_http_2(missing_arguments())) }
            when the_declared_length_is_zero {
                let declared: &'static [&'static str] = &["0"];
                to runs_the_middleware_and_answers_the_missing_arguments_on_every_way { equal(each_way_over_http_2(missing_arguments())) }
            }
            when the_declared_length_is_zero_in_19_digits {
                let declared: &'static [&'static str] = &["0000000000000000000"];
                to runs_the_middleware_and_answers_the_missing_arguments_on_every_way { equal(each_way_over_http_2(missing_arguments())) }
            }
            when the_declared_length_is_zero_in_20_digits {
                let declared: &'static [&'static str] = &["00000000000000000000"];
                to is_reset_before_the_route_on_every_way { equal(each_way_over_http_2(reset_before_the_route(0))) }
            }
            when the_declared_length_is_not_digits {
                let declared: &'static [&'static str] = &["abc"];
                to is_reset_before_the_route_on_every_way { equal(each_way_over_http_2(reset_before_the_route(0))) }
            }
            when the_declared_length_is_a_number_within_the_limit {
                let declared: &'static [&'static str] = &["10"];
                to is_reset_before_the_route_on_every_way { equal(each_way_over_http_2(reset_before_the_route(0))) }
            }
            when the_declared_length_exceeds_the_limit {
                let declared: &'static [&'static str] = &["65"];
                to is_reset_before_the_route_on_every_way { equal(each_way_over_http_2(reset_before_the_route(0))) }
            }
            when the_declared_length_is_empty {
                let declared: &'static [&'static str] = &[""];
                to is_reset_before_the_route_on_every_way { equal(each_way_over_http_2(reset_before_the_route(0))) }
            }
        }
        when data_follows_its_headers {
            let body = vec!["name=Alice".to_owned()];
            to runs_the_middleware_and_the_function_on_every_way { equal(each_way_over_http_2(ran_over_http_2("5"))) }
            when the_declared_length_is_that_of_the_body {
                let declared: &'static [&'static str] = &["10"];
                to runs_the_middleware_and_the_function_on_every_way { equal(each_way_over_http_2(ran_over_http_2("5"))) }
            }
            when the_declared_length_is_shorter_than_the_body {
                let declared: &'static [&'static str] = &["5"];
                to is_reset_after_the_middleware_ran_on_every_way { equal(each_way_over_http_2(reset_after_the_middleware())) }
            }
            when the_declared_length_is_empty {
                let declared: &'static [&'static str] = &[""];
                to is_reset_before_the_route_and_takes_no_body_on_every_way { equal(each_way_over_http_2(reset_before_the_route(1))) }
            }
            when two_different_lengths_are_declared {
                let declared: &'static [&'static str] = &["10", "65"];
                to is_reset_before_the_route_and_takes_no_body_on_every_way { equal(each_way_over_http_2(reset_before_the_route(1))) }
            }
            when the_length_of_the_body_is_declared_twice {
                let declared: &'static [&'static str] = &["10", "10"];
                to runs_the_middleware_and_the_function_on_every_way { equal(each_way_over_http_2(ran_over_http_2("5"))) }
            }
            when the_declared_length_has_20_digits {
                let declared: &'static [&'static str] = &["00000000000000000010"];
                to is_reset_before_the_route_and_takes_no_body_on_every_way { equal(each_way_over_http_2(reset_before_the_route(1))) }
            }
            when the_declared_length_is_not_digits {
                let declared: &'static [&'static str] = &["abc"];
                to is_reset_before_the_route_and_takes_no_body_on_every_way { equal(each_way_over_http_2(reset_before_the_route(1))) }
            }
            // Three frames, as two do not tell the sum of all frames from the
            // sum of the last two. A declared length beyond the limit is
            // refused before the body is read, so it meets no frames here.
            when the_body_arrives_in_three_frames {
                let body = vec!["na".to_owned(), "me=Alic".to_owned(), "e".to_owned()];
                to runs_the_middleware_and_the_function_on_every_way { equal(each_way_over_http_2(ran_over_http_2("5"))) }
                when the_declared_length_is_that_of_the_body {
                    let declared: &'static [&'static str] = &["10"];
                    to runs_the_middleware_and_the_function_on_every_way { equal(each_way_over_http_2(ran_over_http_2("5"))) }
                }
                when the_declared_length_is_shorter_than_the_body {
                    let declared: &'static [&'static str] = &["5"];
                    to is_reset_after_the_middleware_ran_on_every_way { equal(each_way_over_http_2(OverHttp2 { unsent: 1, ..reset_after_the_middleware() })) }
                }
                when the_declared_length_is_longer_than_the_body {
                    let declared: &'static [&'static str] = &["11"];
                    to is_reset_after_the_middleware_ran_on_every_way { equal(each_way_over_http_2(reset_after_the_middleware())) }
                }
            }
            when the_body_equals_the_limit {
                let body = vec![format!("name={}", "A".repeat(59))];
                let declared: &'static [&'static str] = &["64"];
                to runs_the_middleware_and_the_function_on_every_way { equal(each_way_over_http_2(ran_over_http_2("59"))) }
                when it_arrives_in_three_frames {
                    let body = vec!["name=".to_owned(), "A".repeat(58), "A".to_owned()];
                    to runs_the_middleware_and_the_function_on_every_way { equal(each_way_over_http_2(ran_over_http_2("59"))) }
                }
            }
            when the_body_exceeds_the_limit {
                let body = vec![format!("name={}", "A".repeat(60))];
                // The routes answer the overflow 413; the service returns the
                // error of the function, whose arguments it could not read.
                to fails_as_the_function_reads_the_body_after_the_middleware_ran {
                    equal(vec![
                        (Registration::Mounted(Mount::CatchAll), read_beyond_the_limit()),
                        (Registration::Mounted(Mount::PerPathConfig), read_beyond_the_limit()),
                        (Registration::Mounted(Mount::PerPathApp), read_beyond_the_limit()),
                        (Registration::OwnHandler, OverHttp2 { answer: Some((500, Some("text/plain".to_owned()), "Args|payload exceeds limit of 64 bytes".to_owned())), ..read_beyond_the_limit() }),
                    ])
                }
                when the_declared_length_is_that_of_the_body {
                    let declared: &'static [&'static str] = &["65"];
                    to is_refused_as_too_large_before_the_middleware_on_every_way { equal(each_way_over_http_2(refused_over_http_2(1))) }
                }
                when it_arrives_in_three_frames {
                    let body = vec!["name=".to_owned(), "A".repeat(59), "A".to_owned()];
                    to fails_as_the_function_reads_the_body_after_the_middleware_ran {
                        equal(vec![
                            (Registration::Mounted(Mount::CatchAll), read_beyond_the_limit()),
                            (Registration::Mounted(Mount::PerPathConfig), read_beyond_the_limit()),
                            (Registration::Mounted(Mount::PerPathApp), read_beyond_the_limit()),
                            (Registration::OwnHandler, OverHttp2 { answer: Some((500, Some("text/plain".to_owned()), "Args|payload exceeds limit of 64 bytes".to_owned())), ..read_beyond_the_limit() }),
                        ])
                    }
                }
            }
            when the_body_is_one_empty_frame {
                let body = vec![String::new()];
                to runs_the_middleware_and_answers_the_missing_arguments_on_every_way { equal(each_way_over_http_2(missing_arguments())) }
                when the_declared_length_is_zero {
                    let declared: &'static [&'static str] = &["0"];
                    to runs_the_middleware_and_answers_the_missing_arguments_on_every_way { equal(each_way_over_http_2(missing_arguments())) }
                }
                when the_declared_length_is_longer_than_the_body {
                    let declared: &'static [&'static str] = &["10"];
                    to is_reset_after_the_middleware_ran_on_every_way { equal(each_way_over_http_2(reset_after_the_middleware())) }
                }
            }
            // Only the routes of the adapter: the handler of the application
            // takes only `POST`.
            when the_method_is_not_that_of_the_function {
                let method = "PUT";
                let ways: &'static [Registration] = &[Registration::Mounted(Mount::CatchAll), Registration::Mounted(Mount::PerPathConfig), Registration::Mounted(Mount::PerPathApp)];
                to is_answered_405_without_waiting_for_the_body_on_every_mount {
                    equal(vec![
                        (Registration::Mounted(Mount::CatchAll), wrong_method_over_http_2()),
                        (Registration::Mounted(Mount::PerPathConfig), wrong_method_over_http_2()),
                        (Registration::Mounted(Mount::PerPathApp), wrong_method_over_http_2()),
                    ])
                }
                when the_declared_length_is_that_of_the_body {
                    let declared: &'static [&'static str] = &["10"];
                    to is_answered_405_without_waiting_for_the_body_on_every_mount {
                        equal(vec![
                            (Registration::Mounted(Mount::CatchAll), wrong_method_over_http_2()),
                            (Registration::Mounted(Mount::PerPathConfig), wrong_method_over_http_2()),
                            (Registration::Mounted(Mount::PerPathApp), wrong_method_over_http_2()),
                        ])
                    }
                }
            }
        }
    }
    // One service across calls: the second call builds the chain, the third
    // shows that each call is checked, the fourth that the chain is kept.
    expect(support::runtime::run(move || one_service_answers(calls))) as calls_of_one_service_of_a_server_function_by_their_declared_length {
        let calls = vec![(vec!["65"], ""), (Vec::new(), "name=Alice"), (vec!["65"], ""), (Vec::new(), "name=Alice")];
        to are_refused_beyond_the_limit_at_each_call_and_build_the_middleware_once {
            equal(vec![(413, WatchedRuns { expression: 0, layer: 0, body: 0 }), (200, WatchedRuns { expression: 1, layer: 1, body: 1 }), (413, WatchedRuns { expression: 0, layer: 0, body: 0 }), (200, WatchedRuns { expression: 0, layer: 0, body: 1 })])
        }
    }
    expect(support::runtime::run(move || redirected_to_about(accept))) as explicit_redirect {
        let accept: &'static [&'static [u8]] = &[b"text/html"];
        to redirect_html_client { have_status(302), have_header("location", Some("/about")), have_header(REDIRECT_HEADER, None) }
        when client_accepts_json { let accept: &'static [&'static [u8]] = &[b"application/json"]; to signal_client_navigation { have_status(200), have_header("location", Some("/about")), have_client_redirect } }
        when html_is_on_the_second_accept_line {
            let accept: &'static [&'static [u8]] = &[b"application/json", b"text/html"];
            to redirect_html_client { have_status(302), have_header("location", Some("/about")), have_header(REDIRECT_HEADER, None) }
        }
        when the_request_has_no_accept { let accept: &'static [&'static [u8]] = &[]; to signal_client_navigation { have_status(200), have_header("location", Some("/about")), have_client_redirect } }
        when client_accepts_anything { let accept: &'static [&'static [u8]] = &[b"*/*"]; to signal_client_navigation { have_status(200), have_header("location", Some("/about")), have_client_redirect } }
        // server_fn 0.8.13 reads `Accept` by `contains("text/html")`, so its
        // form redirect sets 302 under q=0 too.
        when html_has_zero_quality { let accept: &'static [&'static [u8]] = &[b"text/html;q=0"]; to keep_the_form_redirect_of_the_dependency { have_status(302), have_header("location", Some("/about")), have_client_redirect } }
        when the_accept_is_not_utf8 { let accept: &'static [&'static [u8]] = &[b"\xff\xfe"]; to signal_client_navigation { have_status(200), have_header("location", Some("/about")), have_client_redirect } }
        // In upper case, so that the form redirect of server_fn 0.8.13 does
        // not set the 302.
        when a_quoted_parameter_of_html_holds_a_comma { let accept: &'static [&'static [u8]] = &[b"TEXT/HTML; profile=\"a,b\""]; to signal_client_navigation { have_status(200), have_header("location", Some("/about")), have_client_redirect } }
        when the_subtype_extends_html_with_a_suffix { let accept: &'static [&'static [u8]] = &[b"TEXT/HTML+JSON"]; to redirect_html_client { have_status(302), have_header("location", Some("/about")), have_header(REDIRECT_HEADER, None) } }
    }
    // A form post without JavaScript, by each way that serves its function:
    // the way does not change where its form redirect leads.
    expect(support::runtime::run(move || served_each_way(form_post(accept, hosts, referer, error)))) as a_form_post_however_its_function_is_served {
        let accept = vec!["text/html"];
        let hosts = vec!["example.test:8080"];
        let referer = Some("http://example.test:8080/form");
        let error = false;
        to return_to_the_form_page { each_way(have_status(302)), each_way(have_header("location", Some("/form"))) }
        when referer_is_missing {
            let referer = None;
            to return_to_the_root { each_way(have_status(302)), each_way(have_header("location", Some("/"))) }
        }
        when referer_is_a_path {
            let referer = Some("/form");
            to return_to_the_form_page { each_way(have_status(302)), each_way(have_header("location", Some("/form"))) }
            when the_path_carries_the_error_of_an_earlier_post {
                let referer = Some("/form?step=2&__path=%2Fapi%2Falways_err&__err=AA");
                to give_the_referer_as_it_is { each_way(have_status(302)), each_way(have_header("location", Some("/form?step=2&__path=%2Fapi%2Falways_err&__err=AA"))) }
            }
        }
        when referer_has_a_query {
            let referer = Some("http://example.test:8080/form?step=2");
            to return_to_the_form_page_with_its_query { each_way(have_status(302)), each_way(have_header("location", Some("/form?step=2"))) }
        }
        when referer_carries_the_error_of_an_earlier_post {
            let referer = Some("http://example.test:8080/form?__path=%2Fapi%2Falways_err&__err=AA");
            to open_the_form_page_without_the_earlier_error { each_way(have_status(302)), each_way(have_header("location", Some("/form"))) }
            // The two fields of the error leave three gaps; the last context
            // fills each of them.
            when the_page_has_a_parameter_of_its_own_before_the_error {
                let referer = Some("http://example.test:8080/form?step=2&__path=%2Fapi%2Falways_err&__err=AA");
                to keep_the_parameter_of_the_page { each_way(have_status(302)), each_way(have_header("location", Some("/form?step=2"))) }
            }
            when the_page_has_a_parameter_of_its_own_after_the_error {
                let referer = Some("http://example.test:8080/form?__path=%2Fapi%2Falways_err&__err=AA&step=2");
                to keep_the_parameter_of_the_page { each_way(have_status(302)), each_way(have_header("location", Some("/form?step=2"))) }
            }
            when the_page_has_parameters_of_its_own_around_each_field_of_the_error {
                let referer = Some("http://example.test:8080/form?tag=b&__path=%2Fapi%2Falways_err&step=2&__err=AA&tag=a");
                to keep_the_parameters_of_the_page_in_their_order { each_way(have_status(302)), each_way(have_header("location", Some("/form?tag=b&step=2&tag=a"))) }
            }
        }
        when referer_uses_other_port {
            let referer = Some("http://example.test:9090/form");
            to answer_with_the_result_of_the_function { each_way(have_status(200)), each_way(have_header("location", None)), each_way(have_body("\"Hello, Alice\"")) }
        }
        when referer_has_other_origin {
            let referer = Some("http://other.test/form");
            to answer_with_the_result_of_the_function { each_way(have_status(200)), each_way(have_header("location", None)), each_way(have_body("\"Hello, Alice\"")) }
        }
        when referer_is_protocol_relative {
            let referer = Some("//other.test/form");
            to answer_with_the_result_of_the_function { each_way(have_status(200)), each_way(have_header("location", None)), each_way(have_body("\"Hello, Alice\"")) }
        }
        when referer_path_begins_with_two_slashes {
            let referer = Some("http://example.test:8080//other.test/form");
            to answer_with_the_result_of_the_function { each_way(have_status(200)), each_way(have_header("location", None)), each_way(have_body("\"Hello, Alice\"")) }
        }
        when referer_has_a_tab_before_a_second_slash {
            let referer = Some("/\t/other.test/form");
            to answer_with_the_result_of_the_function { each_way(have_status(200)), each_way(have_header("location", None)), each_way(have_body("\"Hello, Alice\"")) }
        }
        when referer_holds_a_space {
            let referer = Some("/form page");
            to answer_with_the_result_of_the_function { each_way(have_status(200)), each_way(have_header("location", None)), each_way(have_body("\"Hello, Alice\"")) }
        }
        // server_fn 0.8.13 reads `Accept` by `contains("text/html")`, so its
        // form redirect is given under q=0 too.
        when html_has_zero_quality {
            let accept = vec!["text/html;q=0"];
            to return_to_the_form_page { each_way(have_status(302)), each_way(have_header("location", Some("/form"))) }
            when referer_uses_other_port {
                let referer = Some("http://example.test:9090/form");
                to answer_with_the_result_of_the_function { each_way(have_status(200)), each_way(have_header("location", None)), each_way(have_body("\"Hello, Alice\"")) }
            }
        }
        when html_is_on_the_second_accept_line {
            let accept = vec!["application/json", "text/html"];
            to return_to_the_form_page { each_way(have_status(302)), each_way(have_header("location", Some("/form"))) }
        }
        when the_accept_does_not_contain_html {
            let accept = vec!["application/json"];
            to answer_with_the_result_of_the_function { each_way(have_status(200)), each_way(have_header("location", None)), each_way(have_body("\"Hello, Alice\"")) }
        }
        when the_request_has_two_host_lines {
            let hosts = vec!["example.test:8080", "other.test"];
            to answer_with_the_result_of_the_function { each_way(have_status(200)), each_way(have_header("location", None)), each_way(have_body("\"Hello, Alice\"")) }
            when referer_is_a_path {
                let referer = Some("/form");
                to return_to_the_form_page { each_way(have_status(302)), each_way(have_header("location", Some("/form"))) }
            }
        }
        when the_function_fails {
            let error = true;
            // server_fn appends `__path` and `__err` to the query of an
            // absolute URL and removes no pair of an earlier error, so the
            // states of that query are opened here; it gives a path or `/` as
            // it is. The other referers are opened one of each kind: none, a
            // path, and the ones whose `Location` is removed for their origin
            // or for the bytes of their reference.
            to return_to_the_form_page_with_the_error { each_way(have_status(302)), each_way(carry_the_error_of_the_function_to("/form")) }
            when referer_is_missing {
                let referer = None;
                to return_to_the_root_without_the_error { each_way(have_status(302)), each_way(have_header("location", Some("/"))) }
            }
            when referer_is_a_path {
                let referer = Some("/form");
                to return_to_the_form_page_without_the_error { each_way(have_status(302)), each_way(have_header("location", Some("/form"))) }
                when the_path_carries_the_error_of_an_earlier_post {
                    let referer = Some("/form?step=2&__path=%2Fapi%2Falways_err&__err=AA");
                    to give_the_referer_as_it_is { each_way(have_status(302)), each_way(have_header("location", Some("/form?step=2&__path=%2Fapi%2Falways_err&__err=AA"))) }
                }
            }
            when referer_has_a_query {
                let referer = Some("http://example.test:8080/form?step=2");
                to return_to_the_form_page_with_its_query_and_the_error { each_way(have_status(302)), each_way(carry_the_error_of_the_function_to("/form?step=2")) }
            }
            when referer_carries_the_error_of_an_earlier_post {
                let referer = Some("http://example.test:8080/form?__path=%2Fapi%2Falways_err&__err=AA");
                to add_the_error_after_the_earlier_one { each_way(have_status(302)), each_way(carry_the_error_of_the_function_to("/form?__path=%2Fapi%2Falways_err&__err=AA")) }
                when the_page_has_parameters_of_its_own_around_each_field_of_the_error {
                    let referer = Some("http://example.test:8080/form?tag=b&__path=%2Fapi%2Falways_err&step=2&__err=AA&tag=a");
                    to keep_the_query_of_the_page_before_the_error { each_way(have_status(302)), each_way(carry_the_error_of_the_function_to("/form?tag=b&__path=%2Fapi%2Falways_err&step=2&__err=AA&tag=a")) }
                }
            }
            when referer_has_other_origin {
                let referer = Some("http://other.test/form");
                to answer_with_the_error_of_the_function { each_way(be_the_error_of_the_function) }
            }
            when referer_path_begins_with_two_slashes {
                let referer = Some("http://example.test:8080//other.test/form");
                to answer_with_the_error_of_the_function { each_way(be_the_error_of_the_function) }
            }
            when referer_has_a_tab_before_a_second_slash {
                let referer = Some("/\t/other.test/form");
                to answer_with_the_error_of_the_function { each_way(be_the_error_of_the_function) }
            }
            when referer_holds_a_space {
                let referer = Some("/form page");
                to answer_with_the_error_of_the_function { each_way(be_the_error_of_the_function) }
            }
            when html_has_zero_quality {
                let accept = vec!["text/html;q=0"];
                to return_to_the_form_page_with_the_error { each_way(have_status(302)), each_way(carry_the_error_of_the_function_to("/form")) }
                when referer_has_other_origin {
                    let referer = Some("http://other.test/form");
                    to answer_with_the_error_of_the_function { each_way(be_the_error_of_the_function) }
                }
            }
            when the_accept_does_not_contain_html {
                let accept = vec!["application/json"];
                to answer_with_the_error_of_the_function { each_way(be_the_error_of_the_function) }
            }
            when the_request_has_two_host_lines {
                let hosts = vec!["example.test:8080", "other.test"];
                to answer_with_the_error_of_the_function { each_way(be_the_error_of_the_function) }
            }
        }
    }
    // What the server-function middleware of a function answers, by each way
    // that serves the function. A middleware that answers without running
    // the service it wraps drops the request before server_fn reads its
    // `Accept` and its `Referer`, so a form post of a page of another origin
    // is opened only under the answers made after the function.
    expect(support::runtime::run(move || served_each_way(answered_spec(answer, accept, referer)))) as middleware_answers {
        let answer = Answer::RedirectsToAnotherOrigin;
        let accept = "application/json";
        let referer: Option<&'static str> = None;
        to keep_its_location { each_way(have_status(302)), each_way(have_header("location", Some(IDENTITY_PROVIDER))) }
        when the_request_is_a_form_post_of_a_page_of_the_origin {
            let accept = "text/html";
            let referer = Some("http://example.test:8080/form");
            to keep_its_location { each_way(have_status(302)), each_way(have_header("location", Some(IDENTITY_PROVIDER))) }
        }
        when the_middleware_redirects_to_a_path {
            let answer = Answer::RedirectsToAPath;
            to keep_its_location { each_way(have_status(302)), each_way(have_header("location", Some("/login"))) }
            when the_request_is_a_form_post_of_a_page_of_the_origin {
                let accept = "text/html";
                let referer = Some("http://example.test:8080/form");
                to keep_its_location { each_way(have_status(302)), each_way(have_header("location", Some("/login"))) }
                when html_has_zero_quality {
                    let accept = "text/html;q=0";
                    to keep_its_location { each_way(have_status(302)), each_way(have_header("location", Some("/login"))) }
                }
            }
        }
        when the_middleware_answers_not_modified {
            let answer = Answer::AnswersNotModified;
            to keep_its_status { each_way(have_status(304)), each_way(have_header("location", None)) }
            when the_request_is_a_form_post_of_a_page_of_the_origin {
                let accept = "text/html";
                let referer = Some("http://example.test:8080/form");
                to keep_its_status { each_way(have_status(304)), each_way(have_header("location", None)) }
            }
        }
        when the_middleware_creates_a_resource_elsewhere {
            let answer = Answer::CreatesElsewhere;
            to keep_its_location { each_way(have_status(201)), each_way(have_header("location", Some("http://other.test/items/1"))) }
            when the_request_is_a_form_post_of_a_page_of_the_origin {
                let accept = "text/html";
                let referer = Some("http://example.test:8080/form");
                to keep_its_location { each_way(have_status(201)), each_way(have_header("location", Some("http://other.test/items/1"))) }
            }
        }
        when the_middleware_replaces_the_response_of_the_function {
            let answer = Answer::Replaces;
            to answer_with_that_response { each_way(have_status(200)), each_way(have_header("location", None)), each_way(have_body("replaced")) }
            when the_request_is_a_form_post_of_a_page_of_the_origin {
                let accept = "text/html";
                let referer = Some("http://example.test:8080/form");
                to answer_with_that_response { each_way(have_status(200)), each_way(have_header("location", None)), each_way(have_body("replaced")) }
            }
            when the_request_is_a_form_post_of_a_page_of_another_origin {
                let accept = "text/html";
                let referer = Some("http://other.test/form");
                to answer_with_that_response { each_way(have_status(200)), each_way(have_header("location", None)), each_way(have_body("replaced")) }
            }
        }
        when the_middleware_redirects_the_response_of_the_function {
            let answer = Answer::RedirectsItsResponse;
            to keep_its_location { each_way(have_status(302)), each_way(have_header("location", Some(IDENTITY_PROVIDER))) }
            when the_request_is_a_form_post_of_a_page_of_the_origin {
                let accept = "text/html";
                let referer = Some("http://example.test:8080/form");
                to keep_its_location { each_way(have_status(302)), each_way(have_header("location", Some(IDENTITY_PROVIDER))) }
            }
            when the_request_is_a_form_post_of_a_page_of_another_origin {
                let accept = "text/html";
                let referer = Some("http://other.test/form");
                to keep_its_location { each_way(have_status(302)), each_way(have_header("location", Some(IDENTITY_PROVIDER))) }
            }
        }
    }
    // For the browser that posts a form to a function that calls
    // `redirect`: it is sent where the function said, as given, with the
    // body of the function. The targets take one outcome each of the rule of
    // "Form redirect", which `redirect` is not under: a path that it keeps,
    // a path whose empty query it cuts, an absolute URL of the origin that it
    // turns into a path, and a URL of another origin, with and without a
    // scheme, that it drops.
    expect(support::runtime::run(move || on_every_mount_answer(redirecting_form_post(target, fails, layered)))) as a_form_post_whose_function_calls_redirect {
        let target = "/about";
        let fails = false;
        let layered = false;
        to sends_the_browser_to_the_target { redirect_on_every_mount("/about", None, &[], DONE) }
        when the_function_fails {
            let fails = true;
            to sends_the_browser_to_the_target_with_the_error_of_the_function { redirect_on_every_mount("/about", Some(RedirectsTo::PATH), &[], BOOM) }
        }
        when a_middleware_redirects_the_response_of_the_function {
            let layered = true;
            to sends_the_browser_to_the_target_of_the_function { redirect_on_every_mount("/about", None, &["redirects"], DONE) }
            when the_function_fails {
                let fails = true;
                to sends_the_browser_to_the_target_of_the_function_with_its_error { redirect_on_every_mount("/about", Some(RedirectsToBehindALayer::PATH), &["redirects"], BOOM) }
            }
        }
        when the_target_is_a_path_that_ends_with_an_empty_query {
            let target = "/about?";
            to sends_the_browser_to_the_target_as_given { redirect_on_every_mount("/about?", None, &[], DONE) }
            when the_function_fails {
                let fails = true;
                to sends_the_browser_to_the_target_as_given_with_the_error_of_the_function { redirect_on_every_mount("/about?", Some(RedirectsTo::PATH), &[], BOOM) }
            }
            when a_middleware_redirects_the_response_of_the_function {
                let layered = true;
                to sends_the_browser_to_the_target_of_the_function_as_given { redirect_on_every_mount("/about?", None, &["redirects"], DONE) }
                when the_function_fails {
                    let fails = true;
                    to sends_the_browser_to_the_target_of_the_function_as_given_with_its_error { redirect_on_every_mount("/about?", Some(RedirectsToBehindALayer::PATH), &["redirects"], BOOM) }
                }
            }
        }
        when the_target_is_an_absolute_url_of_the_origin {
            let target = "http://example.test:8080/about";
            to sends_the_browser_to_the_target_as_given { redirect_on_every_mount("http://example.test:8080/about", None, &[], DONE) }
            when the_function_fails {
                let fails = true;
                to sends_the_browser_to_the_target_as_given_with_the_error_of_the_function { redirect_on_every_mount("http://example.test:8080/about", Some(RedirectsTo::PATH), &[], BOOM) }
            }
            when a_middleware_redirects_the_response_of_the_function {
                let layered = true;
                to sends_the_browser_to_the_target_of_the_function_as_given { redirect_on_every_mount("http://example.test:8080/about", None, &["redirects"], DONE) }
                when the_function_fails {
                    let fails = true;
                    to sends_the_browser_to_the_target_of_the_function_as_given_with_its_error { redirect_on_every_mount("http://example.test:8080/about", Some(RedirectsToBehindALayer::PATH), &["redirects"], BOOM) }
                }
            }
        }
        when the_target_is_of_another_origin {
            let target = "https://accounts.example/consent";
            to sends_the_browser_to_the_other_origin { redirect_on_every_mount("https://accounts.example/consent", None, &[], DONE) }
            when the_function_fails {
                let fails = true;
                to sends_the_browser_to_the_other_origin_with_the_error_of_the_function { redirect_on_every_mount("https://accounts.example/consent", Some(RedirectsTo::PATH), &[], BOOM) }
            }
            when a_middleware_redirects_the_response_of_the_function {
                let layered = true;
                to sends_the_browser_to_the_other_origin_of_the_function { redirect_on_every_mount("https://accounts.example/consent", None, &["redirects"], DONE) }
                when the_function_fails {
                    let fails = true;
                    to sends_the_browser_to_the_other_origin_of_the_function_with_its_error { redirect_on_every_mount("https://accounts.example/consent", Some(RedirectsToBehindALayer::PATH), &["redirects"], BOOM) }
                }
            }
        }
        when the_target_names_another_origin_without_a_scheme {
            let target = "//accounts.example/consent";
            to sends_the_browser_to_the_other_origin { redirect_on_every_mount("//accounts.example/consent", None, &[], DONE) }
            when the_function_fails {
                let fails = true;
                to sends_the_browser_to_the_other_origin_with_the_error_of_the_function { redirect_on_every_mount("//accounts.example/consent", Some(RedirectsTo::PATH), &[], BOOM) }
            }
            when a_middleware_redirects_the_response_of_the_function {
                let layered = true;
                to sends_the_browser_to_the_other_origin_of_the_function { redirect_on_every_mount("//accounts.example/consent", None, &["redirects"], DONE) }
                when the_function_fails {
                    let fails = true;
                    to sends_the_browser_to_the_other_origin_of_the_function_with_its_error { redirect_on_every_mount("//accounts.example/consent", Some(RedirectsToBehindALayer::PATH), &["redirects"], BOOM) }
                }
            }
        }
    }
    expect(support::runtime::run(move || response(layered_spec(layers), mount))) as middleware_layers {
        let layers = Layers::None;
        let mount = Mount::CatchAll;
        to answer_from_the_function_alone { have_status(200), have_body("\"ran\""), have_header_lines("x-layer", &[]) }
        when the_function_lists_one_middleware {
            let layers = Layers::One;
            to answer_through_that_middleware { have_status(200), have_body("\"ran\""), have_header_lines("x-layer", &["first"]) }
        }
        when the_function_lists_two_middleware {
            let layers = Layers::Two;
            to answer_through_the_second_around_the_first { have_status(200), have_body("\"ran\""), have_header_lines("x-layer", &["first", "second"]) }
        }
        when registration_is_per_path {
            let mount = Mount::PerPathConfig;
            to answer_from_the_function_alone { have_status(200), have_body("\"ran\""), have_header_lines("x-layer", &[]) }
            when the_function_lists_one_middleware {
                let layers = Layers::One;
                to answer_through_that_middleware { have_status(200), have_body("\"ran\""), have_header_lines("x-layer", &["first"]) }
            }
            when the_function_lists_two_middleware {
                let layers = Layers::Two;
                to answer_through_the_second_around_the_first { have_status(200), have_body("\"ran\""), have_header_lines("x-layer", &["first", "second"]) }
            }
        }
    }
    expect(support::runtime::run(move || response(RequestSpec { uri: MultiLocation::PATH.into(), body: String::new(), ..Default::default() }, Mount::CatchAll))) as response_options_location {
        to replace_singleton { have_status(200), have_header("location", Some("/two")) }
    }
    expect(support::runtime::run(move || response(RequestSpec { uri: ProbePath::PATH.into(), body: String::new(), ..Default::default() }, Mount::CatchAll))) as request_path_extraction {
        to return_request_path { have_status(200), have_body("\"/api/probe_path\"") }
    }
    expect(support::runtime::run(move || async move { redirect_parts(path, accept) })) as redirect_options {
        let path = "/about";
        let accept: &'static [&'static [u8]] = &[b"text/html"];
        to set_redirect { equal((Some(StatusCode::FOUND), Some("/about".to_string()))) }
        when target_has_invalid_header_bytes { let path = "/about\r\ninvalid"; to leave_options_unchanged { equal((None, None)) } }
        when html_is_on_the_second_accept_line { let accept: &'static [&'static [u8]] = &[b"application/json", b"text/html"]; to set_redirect { equal((Some(StatusCode::FOUND), Some("/about".to_string()))) } }
        when an_accept_line_holds_html_next_to_a_byte_that_is_not_utf8 { let accept: &'static [&'static [u8]] = &[b"text/html, \xff"]; to set_redirect { equal((Some(StatusCode::FOUND), Some("/about".to_string()))) } }
    }
    expect(lookup(path, method)) as registered_service_lookup {
        let path = EchoName::PATH;
        let method = Method::POST;
        to find_registered_service { be_true }
        when method_is_wrong { let method = Method::GET; to find_no_service { be_false } }
        when path_is_missing {
            let path = "/api/does_not_exist";
            to find_no_service { be_false }
            when method_is_get { let method = Method::GET; to find_no_service { be_false } }
        }
    }
}

#[server(name = StreamsTwoPieces, prefix = "/api", endpoint = "streams_two_pieces", output = server_fn::codec::Streaming, server = crate::NtexServerFnBackend)]
async fn streams_two_pieces() -> Result<server_fn::codec::ByteStream, ServerFnError> {
    Ok(server_fn::codec::ByteStream::from(futures::stream::iter([
        "first ", "second",
    ])))
}

/// The content of the answer of [`AnswerInAnEncodingOfTheApplication`].
const CONTENT: &str = "left,right";

/// The output encoding of [`AnswerInAnEncodingOfTheApplication`].
struct EncodingOfTheApplication;

impl server_fn::ContentType for EncodingOfTheApplication {
    const CONTENT_TYPE: &'static str = "application/x-example";
}

impl server_fn::codec::Encoding for EncodingOfTheApplication {
    const METHOD: Method = Method::POST;
}

/// Media types that are field values, each with the change that would alter
/// it on its way to the answer.
const FIELD_VALUES: [&str; 5] = [
    // No parameter, and a type outside `text/*`: a default in its place.
    "application/x-example",
    // A parameter: a cut at `;`.
    "text/csv; charset=utf-8",
    // Upper case in the value of a parameter: a change of case.
    "multipart/mixed; boundary=PartA",
    // Upper case in the type and two spaces in a quoted string: a parse and
    // a rebuild of the media type.
    "Text/X-Example; note=\"two  spaces\"",
    // Bytes outside ASCII, which a field value may hold: a check of ASCII.
    // The generated names of `field_values` hold ASCII bytes only, since a
    // byte outside ASCII cannot stand alone in a `str`.
    "text/x-example; note=\u{e9}",
];

/// Whether a field value may hold `byte` between two of its other bytes
/// (RFC 9110, section 5.5): a horizontal tab, a space or a visible ASCII
/// character.
fn inside_a_field_value(byte: u8) -> bool {
    byte == b'\t' || (b' '..=b'~').contains(&byte)
}

/// `text/csv` with the ASCII byte `byte` in its middle.
fn text_csv_holding(byte: u8) -> String {
    format!("text/c{}sv", char::from(byte))
}

/// [`FIELD_VALUES`], then `text/csv` with each ASCII byte in its middle that
/// a field value may hold there.
fn field_values() -> Vec<String> {
    FIELD_VALUES
        .map(str::to_owned)
        .into_iter()
        .chain(
            (0..=127u8)
                .filter(|byte| inside_a_field_value(*byte))
                .map(text_csv_holding),
        )
        .collect()
}

/// `text/csv` with each ASCII byte that a field value cannot hold (RFC 9110,
/// section 5.5) first, in its middle and last.
// Each such byte goes to each place, since the check of a field value does
// not depend on the place of a byte. The table of field values places no
// byte at the ends: a visible character there is the same byte as inside,
// and a space or a horizontal tab there is still a header value for ntex.
fn no_field_values() -> Vec<String> {
    (0..=127u8)
        .filter(|byte| !inside_a_field_value(*byte))
        .flat_map(|byte| {
            let character = char::from(byte);
            [
                format!("{character}text/csv"),
                text_csv_holding(byte),
                format!("text/csv{character}"),
            ]
        })
        .collect()
}

/// The media types of the table `table`: [`field_values`] for `fieldvalues`
/// and [`no_field_values`] for any other text.
fn names_of(table: &str) -> Vec<String> {
    if table == "fieldvalues" {
        field_values()
    } else {
        no_field_values()
    }
}

/// [`CONTENT`], which [`EncodingOfTheApplication`] hands to the response as
/// `form` says (`stream`, `string`, and bytes for any other text), under the
/// media type `name`.
struct Handed {
    form: String,
    name: String,
}

impl<E, Response> server_fn::codec::IntoRes<EncodingOfTheApplication, Response, E> for Handed
where
    Response: server_fn::response::TryRes<E>,
    E: server_fn::error::FromServerFnError,
{
    async fn into_res(self) -> Result<Response, E> {
        let name = self.name.as_str();
        let content = server_fn::Bytes::from_static(CONTENT.as_bytes());
        match self.form.as_str() {
            "stream" => Response::try_from_stream(
                name,
                futures::stream::iter([Ok::<_, server_fn::Bytes>(content)]),
            ),
            "string" => Response::try_from_string(name, CONTENT.to_owned()),
            _ => Response::try_from_bytes(name, content),
        }
    }
}

impl<E, Response> server_fn::codec::FromRes<EncodingOfTheApplication, Response, E> for Handed
where
    Response: server_fn::response::ClientRes<E> + Send,
    E: server_fn::error::FromServerFnError,
{
    async fn from_res(_: Response) -> Result<Self, E> {
        Err(E::from_server_fn_error(
            server_fn::error::ServerFnErrorErr::Deserialization(
                "no client reads this encoding".into(),
            ),
        ))
    }
}

#[server(name = AnswerInAnEncodingOfTheApplication, prefix = "/api", endpoint = "answer_in_an_encoding_of_the_application", output = EncodingOfTheApplication, server = crate::NtexServerFnBackend)]
async fn answer_in_an_encoding_of_the_application(
    form: String,
    table: String,
    index: usize,
) -> Result<Handed, ServerFnError> {
    match names_of(&table).get(index) {
        Some(name) => Ok(Handed {
            form,
            name: name.clone(),
        }),
        None => Err(ServerFnError::new(format!(
            "the table {table} has no media type at {index}"
        ))),
    }
}

/// The answer to a call of [`AnswerInAnEncodingOfTheApplication`] for each
/// media type of the table `table` of [`names_of`], with that media type:
/// the content handed as `form` says, in a request with the `Accept` field
/// `accept` and the `Referer` field `referer`, if any.
async fn answered_under_each(
    form: &'static str,
    table: &'static str,
    accept: &'static str,
    referer: Option<&'static str>,
) -> Vec<(String, Snapshot)> {
    let mut answers = Vec::new();
    for (index, name) in names_of(table).into_iter().enumerate() {
        let spec = RequestSpec {
            uri: AnswerInAnEncodingOfTheApplication::PATH.into(),
            body: format!("form={form}&table={table}&index={index}"),
            accept: vec![accept],
            referer,
            ..Default::default()
        };
        answers.push((name, response(spec, Mount::CatchAll).await));
    }
    answers
}

/// `assertion` over the answer for each media type, naming the media types
/// on which it fails.
fn for_each_name(
    assertion: impl Fn(&str, &Snapshot) -> AssertionResult,
) -> impl Fn(&Vec<(String, Snapshot)>) -> AssertionResult {
    move |answers| {
        let failures = answers
            .iter()
            .filter_map(|(name, answer)| {
                assertion(name, answer)
                    .err()
                    .map(|error| format!("for {name:?}: {}", error.message.join("; ")))
            })
            .collect::<Vec<_>>();
        if failures.is_empty() {
            Ok(())
        } else {
            Err(AssertionError::new(failures))
        }
    }
}

/// The status 200, one `Content-Type` line that is `name` byte for byte, and
/// the body [`CONTENT`].
fn named_by_it(name: &str, answer: &Snapshot) -> AssertionResult {
    have_status(200)(answer)?;
    let lines = answer.head.values("content-type");
    if lines != [name.as_bytes()] {
        return Err(AssertionError::new(vec![format!(
            "expected one Content-Type line {name:?}, got {:?}",
            lines
                .iter()
                .map(|line| String::from_utf8_lossy(line))
                .collect::<Vec<_>>()
        )]));
    }
    have_body(CONTENT)(answer)
}

/// How `ServerFnError` serializes an error of the variant `Response` up to
/// its message, which ntex words.
const AN_ERROR_FOR_A_RESPONSE: &[u8] = b"Response|";

/// The answer of `Res::error_response` for an error of the variant
/// `Response` of [`AnswerInAnEncodingOfTheApplication`]: the status 500, the
/// path of the function in the field of a server-function error, the media
/// type of the encoding of `ServerFnError`, a body that is that error without
/// [`CONTENT`], and no `Location`.
fn the_error_of_server_fn_for_a_response(_: &str, answer: &Snapshot) -> AssertionResult {
    let mut failures = [
        have_status(500)(answer),
        have_header("location", None)(answer),
        have_header(
            server_fn::error::SERVER_FN_ERROR_HEADER,
            Some(AnswerInAnEncodingOfTheApplication::PATH),
        )(answer),
        have_header("content-type", Some("text/plain"))(answer),
        omit(CONTENT)(answer),
    ]
    .into_iter()
    .filter_map(Result::err)
    .flat_map(|error| error.message)
    .collect::<Vec<_>>();
    if !answer.body.starts_with(AN_ERROR_FOR_A_RESPONSE) {
        failures.push(format!(
            "expected a body that begins with {:?}, got {:?}",
            String::from_utf8_lossy(AN_ERROR_FOR_A_RESPONSE),
            String::from_utf8_lossy(&answer.body)
        ));
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(AssertionError::new(failures))
    }
}

/// The status 302 and one `Location` line to the form page `/form` whose
/// query carries an error of the variant `Response` of
/// [`AnswerInAnEncodingOfTheApplication`], as `ServerFnUrlError::to_url` of
/// server_fn appends it.
fn the_form_page_with_that_error(_: &str, answer: &Snapshot) -> AssertionResult {
    have_status(302)(answer)?;
    let locations = answer.head.values("location");
    match locations.as_slice() {
        [only]
            if read_the_error_of_a_function(only).is_some_and(|(page, function, error)| {
                page == "/form"
                    && function == AnswerInAnEncodingOfTheApplication::PATH
                    && error.starts_with(AN_ERROR_FOR_A_RESPONSE)
            }) =>
        {
            Ok(())
        }
        _ => Err(AssertionError::new(vec![format!(
            "expected one Location line to /form with an error for a response of {}, got {:?}",
            AnswerInAnEncodingOfTheApplication::PATH,
            locations
                .iter()
                .map(|line| String::from_utf8_lossy(line))
                .collect::<Vec<_>>()
        )])),
    }
}

// The answer of a server function, for its HTTP client, which reads the type
// of the content from it: when the function gave its result, the
// `Content-Type` of the answer is the media type that the output encoding of
// the function named, and a media type that is no field value fails the call
// with an error of server_fn; when the function failed and the request has no
// `Accept` line, the answer is a 500 whose `Content-Type` is `text/plain`, the
// encoding of its error.
lets_expect! {
    expect(support::runtime::run(move || response(RequestSpec { uri: uri.into(), body: body.into(), accept, ..Default::default() }, Mount::CatchAll))) as the_content_type_of_the_answer_of_a_server_function {
        let uri = EchoName::PATH;
        let body = "name=Alice";
        let accept = vec!["application/json"];

        to names_the_media_type_of_its_output_encoding { have_status(200), have_header("content-type", Some("application/json")), have_body("\"Hello, Alice\"") }
        when its_output_encoding_hands_the_content_as_a_stream {
            let uri = StreamsTwoPieces::PATH;
            let body = "";
            to names_the_media_type_of_its_output_encoding { have_status(200), have_header("content-type", Some("application/octet-stream")), have_body("first second") }
        }
        when the_function_fails {
            let uri = AlwaysErr::PATH;
            let body = "";
            when the_request_has_no_accept_line {
                let accept = Vec::new();
                to report_error_encoding { have_status(500), have_header("content-type", Some("text/plain")) }
            }
        }
    }
    expect(support::runtime::run(move || answered_under_each(form, table, accept, referer))) as the_media_type_that_an_output_encoding_of_the_application_names {
        let form = "bytes";
        let table = "fieldvalues";
        let accept = "application/json";
        let referer: Option<&'static str> = None;

        to is_the_content_type_of_the_answer { for_each_name(named_by_it) }
        when the_name_is_no_field_value {
            let table = "nofieldvalues";
            to answers_with_the_error_of_server_fn_for_a_response { for_each_name(the_error_of_server_fn_for_a_response) }
            when the_call_is_a_form_post {
                let accept = "text/html";
                let referer = Some("http://example.test:8080/form");
                to returns_to_the_form_page_with_that_error { for_each_name(the_form_page_with_that_error) }
            }
        }
        when it_hands_the_content_as_a_stream {
            let form = "stream";
            to is_the_content_type_of_the_answer { for_each_name(named_by_it) }
            when the_name_is_no_field_value {
                let table = "nofieldvalues";
                to answers_with_the_error_of_server_fn_for_a_response { for_each_name(the_error_of_server_fn_for_a_response) }
                when the_call_is_a_form_post {
                    let accept = "text/html";
                    let referer = Some("http://example.test:8080/form");
                    to returns_to_the_form_page_with_that_error { for_each_name(the_form_page_with_that_error) }
                }
            }
        }
        when it_hands_the_content_as_a_string {
            let form = "string";
            to is_the_content_type_of_the_answer { for_each_name(named_by_it) }
            when the_name_is_no_field_value {
                let table = "nofieldvalues";
                to answers_with_the_error_of_server_fn_for_a_response { for_each_name(the_error_of_server_fn_for_a_response) }
                when the_call_is_a_form_post {
                    let accept = "text/html";
                    let referer = Some("http://example.test:8080/form");
                    to returns_to_the_form_page_with_that_error { for_each_name(the_form_page_with_that_error) }
                }
            }
        }
    }
}

/// A `GET` call of [`EchoNameGet`] with an `Accept` field line for each of
/// `accept`, in their order, and `referer`, if any, as its `Referer`.
fn get_spec(accept: &'static [&'static str], referer: Option<&'static str>) -> RequestSpec {
    RequestSpec {
        uri: format!("{}?name=Alice", EchoNameGet::PATH),
        method: "GET",
        body: String::new(),
        accept: accept.to_vec(),
        referer,
        ..Default::default()
    }
}

lets_expect! {
    expect(support::runtime::run(move || served(spec, registration))) as the_vary_of_the_response_of_a_server_function {
        let accept: &'static [&'static str] = &["application/json"];
        let referer: Option<&'static str> = None;
        let spec = get_spec(accept, referer);
        let registration = Registration::Mounted(Mount::CatchAll);

        to names_accept { have_header_members("vary", &["Accept"]) }

        when the_request_has_no_accept {
            let accept: &'static [&'static str] = &[];
            to names_accept { have_header_members("vary", &["Accept"]) }
        }

        when the_accept_names_html_in_upper_case {
            let accept: &'static [&'static str] = &["TEXT/HTML"];
            let referer = Some("http://example.test:8080/form");
            to names_accept { have_header_members("vary", &["Accept"]) }
        }

        when the_accept_contains_text_html {
            let accept: &'static [&'static str] = &["text/html"];

            to names_accept_and_referer { have_header_members("vary", &["Accept", "Referer"]) }

            when the_referer_has_the_origin_of_the_request {
                let referer = Some("http://example.test:8080/form");
                to names_accept_and_referer { have_header_members("vary", &["Accept", "Referer"]) }
            }

            when the_referer_has_another_origin {
                let referer = Some("http://other.test/form");
                to names_accept_and_referer { have_header_members("vary", &["Accept", "Referer"]) }
            }

            when the_html_range_has_the_weight_zero {
                let accept: &'static [&'static str] = &["text/html;q=0"];
                to names_accept_and_referer { have_header_members("vary", &["Accept", "Referer"]) }
            }

            when registration_is_per_path {
                let registration = Registration::Mounted(Mount::PerPathConfig);
                to names_accept_and_referer { have_header_members("vary", &["Accept", "Referer"]) }
            }
        }

        when registration_is_per_path {
            let registration = Registration::Mounted(Mount::PerPathConfig);
            to names_accept { have_header_members("vary", &["Accept"]) }
        }

        when registration_is_per_path_on_the_app {
            let registration = Registration::Mounted(Mount::PerPathApp);
            to names_accept { have_header_members("vary", &["Accept"]) }
        }
    }

    expect(support::runtime::run(move || served(spec, registration))) as the_vary_of_the_response_of_a_server_function_to_a_post {
        let spec = form_spec("application/json", None, false);
        let registration = Registration::Mounted(Mount::CatchAll);

        to names_accept { have_header_members("vary", &["Accept"]) }

        when the_accept_contains_text_html {
            let spec = form_spec("text/html", None, false);
            to names_accept_and_referer { have_header_members("vary", &["Accept", "Referer"]) }
        }

        when the_function_fails {
            let spec = form_spec("application/json", None, true);
            to names_accept { have_header_members("vary", &["Accept"]) }
        }

        when the_service_is_run_by_the_applications_own_handler {
            let registration = Registration::OwnHandler;
            let spec = form_spec("text/html", Some("http://example.test:8080/form"), false);
            to names_no_field { have_status(302), have_header("location", Some("/form")), have_header("vary", None) }
        }

        when the_middleware_replaces_the_response_of_the_function {
            let spec = answered_spec(Answer::Replaces, "application/json", None);
            to names_no_field { have_status(200), have_body("replaced"), have_header("vary", None) }
            when the_request_is_a_form_post_of_a_page_of_the_origin {
                let spec = answered_spec(Answer::Replaces, "text/html", Some("http://example.test:8080/form"));
                to names_no_field { have_status(200), have_body("replaced"), have_header("vary", None) }
            }
        }

        when the_middleware_answers_in_place_of_the_function {
            let spec = answered_spec(Answer::RedirectsToAnotherOrigin, "application/json", None);
            to names_no_field { have_status(302), have_header("location", Some(IDENTITY_PROVIDER)), have_header("vary", None) }
        }

        when the_middleware_redirects_the_response_of_the_function {
            let spec = answered_spec(Answer::RedirectsItsResponse, "application/json", None);
            to names_accept { have_header_members("vary", &["Accept"]) }
            when the_request_is_a_form_post_of_a_page_of_another_origin {
                let spec = answered_spec(Answer::RedirectsItsResponse, "text/html", Some("http://other.test/form"));
                to names_accept_and_referer { have_header_members("vary", &["Accept", "Referer"]) }
            }
        }
    }
}

#[derive(Clone, Copy)]
enum Rejection {
    MissingUpgrade,
    MissingVersion,
    UnsupportedVersion,
    PayloadOverflow,
}

// The rejected response owns its body metadata; the application has already
// supplied independent headers and metadata for a response that never completed.
fn rejected_response_context() {
    let options = use_context::<crate::ResponseOptions>().unwrap();
    options.set_status(StatusCode::ACCEPTED);
    options.append_header(
        header::SET_COOKIE,
        header::HeaderValue::from_static("session=one; HttpOnly"),
    );
    options.append_header(
        header::SET_COOKIE,
        header::HeaderValue::from_static("csrf=two; SameSite=Lax"),
    );
    options.append_header(header::VARY, header::HeaderValue::from_static("Accept"));
    options.append_header(header::VARY, header::HeaderValue::from_static("Origin"));
    options.insert_header(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("public, max-age=60"),
    );
    options.insert_header(
        header::EXPIRES,
        header::HeaderValue::from_static("Thu, 01 Jan 2099 00:00:00 GMT"),
    );
    options.insert_header(
        header::LOCATION,
        header::HeaderValue::from_static("/account"),
    );
    options.append_header(
        header::HeaderName::from_static("x-application"),
        header::HeaderValue::from_static("first"),
    );
    options.append_header(
        header::HeaderName::from_static("x-application"),
        header::HeaderValue::from_static("second"),
    );
    for (name, value) in [
        (header::CONTENT_TYPE, "application/json"),
        (header::CONTENT_LENGTH, "999"),
        (header::CONTENT_ENCODING, "gzip"),
        (header::CONTENT_RANGE, "bytes 0-998/999"),
        (header::CONTENT_LANGUAGE, "fr"),
        (header::CONTENT_LOCATION, "/old-representation"),
        (header::TRANSFER_ENCODING, "chunked"),
        (header::ETAG, "\"old\""),
        (header::LAST_MODIFIED, "Wed, 21 Oct 2015 07:28:00 GMT"),
        (header::ACCEPT_RANGES, "bytes"),
        (header::SEC_WEBSOCKET_VERSION, "999"),
        (header::CONTENT_DISPOSITION, "attachment"),
        (
            header::HeaderName::from_static("content-digest"),
            "sha-256=:aGVsbG8=:",
        ),
        (
            header::HeaderName::from_static("repr-digest"),
            "sha-256=:aGVsbG8=:",
        ),
        (
            header::HeaderName::from_static("digest"),
            "sha-256=aGVsbG8=",
        ),
        (header::HeaderName::from_static("content-x-unknown"), "1"),
        (header::CONTENT_SECURITY_POLICY, "default-src 'self'"),
    ] {
        options.insert_header(name, header::HeaderValue::from_static(value));
    }
}

async fn rejected_response(rejection: Rejection, per_path: bool) -> Snapshot {
    use crate::LeptosRoutes;
    let app = NtexApp::new().with_config(
        ntex::web::WebAppConfig::new()
            .set_value(crate::LeptosServerFnConfig::new().with_payload_limit(1)),
    );
    let app = if per_path {
        app.leptos_routes_with_context(Vec::new(), rejected_response_context, || ())
    } else {
        app.route(
            "/api/{tail}*",
            crate::handle_server_fns_with_context(rejected_response_context),
        )
    };
    let app = test::init_service(app.default_service(applications_default_service())).await;
    let call = match rejection {
        Rejection::PayloadOverflow => Call::post(EchoName::PATH)
            .header("content-type", "application/x-www-form-urlencoded")
            .body(["name=Alice"]),
        Rejection::MissingUpgrade => Call::get(EchoWebsocket::PATH),
        Rejection::MissingVersion => Call::get(EchoWebsocket::PATH)
            .header("upgrade", "websocket")
            .header("connection", "upgrade"),
        Rejection::UnsupportedVersion => Call::get(EchoWebsocket::PATH)
            .header("upgrade", "websocket")
            .header("connection", "upgrade")
            .header("sec-websocket-version", "999"),
    };
    support::http::call(&app, call).await
}

/// The fields of the application class that [`rejected_response_context`]
/// sets, with the values of each in the order it sets them.
fn carry_the_application_fields_of_the_context(response: &Snapshot) -> AssertionResult {
    every([
        have_header("location", Some("/account"))(response),
        have_header("content-security-policy", Some("default-src 'self'"))(response),
        have_header_lines(
            "set-cookie",
            &["session=one; HttpOnly", "csrf=two; SameSite=Lax"],
        )(response),
        have_header_lines("vary", &["Accept", "Origin"])(response),
        have_header_lines("x-application", &["first", "second"])(response),
    ])
}

/// No transport, content, selection or freshness field that
/// [`rejected_response_context`] sets: no line of each such name. Each leaf
/// states the lines of `sec-websocket-version`, since a refusal of an
/// unsupported version carries one of its own.
fn leave_out_the_other_fields_of_the_context(response: &Snapshot) -> AssertionResult {
    let absent = [
        "content-length",
        "transfer-encoding",
        "content-encoding",
        "content-range",
        "etag",
        "last-modified",
        "accept-ranges",
        "content-digest",
        "digest",
        "content-x-unknown",
        "content-language",
        "content-location",
        "content-disposition",
        "repr-digest",
        "expires",
    ]
    .map(|name| have_header(name, None)(response));
    every(absent)
}

/// The reason phrase is `expected`.
fn have_reason(expected: &'static str) -> impl Fn(&Snapshot) -> AssertionResult {
    move |snapshot| {
        if snapshot.head.reason == expected {
            Ok(())
        } else {
            Err(AssertionError::new(vec![format!(
                "expected the reason phrase {expected:?}, got {:?}",
                snapshot.head.reason
            )]))
        }
    }
}

/// Every failure of `results`.
fn every(results: impl IntoIterator<Item = AssertionResult>) -> AssertionResult {
    let failures: Vec<String> = results
        .into_iter()
        .filter_map(Result::err)
        .flat_map(|error| error.message)
        .collect();
    if failures.is_empty() {
        Ok(())
    } else {
        Err(AssertionError::new(failures))
    }
}

lets_expect! {
    expect(support::runtime::run(move || rejected_response(rejection, per_path))) as rejected_server_response_completion {
        let rejection = Rejection::MissingUpgrade;
        let per_path = false;
        to preserves_application_headers_and_the_handshake_error {
            have_status(400), have_reason("No WebSocket UPGRADE header found"), have_body(""),
            have_header("content-type", None), have_header("sec-websocket-version", None),
            have_header_lines("cache-control", &["no-store"]),
            carry_the_application_fields_of_the_context,
            leave_out_the_other_fields_of_the_context
        }
        when registration_is_per_path {
            let per_path = true;
            to preserves_application_headers_and_the_handshake_error {
                have_status(400), have_reason("No WebSocket UPGRADE header found"), have_body(""),
                have_header("content-type", None), have_header("sec-websocket-version", None),
                have_header_lines("cache-control", &["no-store"]),
                carry_the_application_fields_of_the_context,
                leave_out_the_other_fields_of_the_context
            }
        }
        when the_version_is_missing {
            let rejection = Rejection::MissingVersion;
            to preserves_application_headers_and_the_version_error {
                have_status(400), have_reason("Websocket version header is required"), have_body(""),
                have_header("content-type", None), have_header("sec-websocket-version", None),
                have_header_lines("cache-control", &["no-store"]),
                carry_the_application_fields_of_the_context,
                leave_out_the_other_fields_of_the_context
            }
            when registration_is_per_path {
                let per_path = true;
                to preserves_application_headers_and_the_version_error {
                    have_status(400), have_reason("Websocket version header is required"), have_body(""),
                    have_header("content-type", None), have_header("sec-websocket-version", None),
                    have_header_lines("cache-control", &["no-store"]),
                    carry_the_application_fields_of_the_context,
                    leave_out_the_other_fields_of_the_context
                }
            }
        }
        when the_version_is_unsupported {
            let rejection = Rejection::UnsupportedVersion;
            to preserves_application_headers_and_the_supported_version {
                have_status(400), have_reason("Unsupported version"), have_body(""),
                have_header("content-type", None), have_header_lines("sec-websocket-version", &["13"]),
                have_header_lines("cache-control", &["no-store"]),
                carry_the_application_fields_of_the_context,
                leave_out_the_other_fields_of_the_context
            }
            when registration_is_per_path {
                let per_path = true;
                to preserves_application_headers_and_the_supported_version {
                    have_status(400), have_reason("Unsupported version"), have_body(""),
                    have_header("content-type", None), have_header_lines("sec-websocket-version", &["13"]),
                    have_header_lines("cache-control", &["no-store"]),
                    carry_the_application_fields_of_the_context,
                    leave_out_the_other_fields_of_the_context
                }
            }
        }
        when the_payload_exceeds_the_budget {
            let rejection = Rejection::PayloadOverflow;
            to preserves_application_headers_and_the_payload_error {
                have_status(413), have_body("payload exceeds limit of 1 bytes"),
                have_header("content-type", Some("text/plain; charset=utf-8")), have_header("sec-websocket-version", None),
                have_header_lines("cache-control", &["no-store"]),
                carry_the_application_fields_of_the_context,
                leave_out_the_other_fields_of_the_context
            }
            when registration_is_per_path {
                let per_path = true;
                to preserves_application_headers_and_the_payload_error {
                    have_status(413), have_body("payload exceeds limit of 1 bytes"),
                    have_header("content-type", Some("text/plain; charset=utf-8")), have_header("sec-websocket-version", None),
                    have_header_lines("cache-control", &["no-store"]),
                    carry_the_application_fields_of_the_context,
                    leave_out_the_other_fields_of_the_context
                }
            }
        }
    }
}
