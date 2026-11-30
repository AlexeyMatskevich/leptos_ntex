//! A request as data, [`Call`], and the response it gets as data,
//! [`Snapshot`], with assertions over a snapshot that take expected values.
//!
//! [`call`] delivers a call to a service in process. The parameters of the
//! wire, the version and the framing, belong to `super::wire`, whose
//! `request` writes a call as bytes. [`answered_to_a_body`] observes what a
//! service in process took of a body by the time it answered, and after, and
//! whether anything still holds that body once the response is read.
//! [`field`], [`field_lines`], [`field_members`] and [`fields`] read the
//! header fields of a map, each line from its bytes.

use std::{cell::Cell, rc::Rc, task::Poll};

use futures::stream;
use lets_expect::{AssertionError, AssertionResult};
use ntex::{
    http::{
        HeaderMap, Method, Payload, Request, Response,
        header::{HeaderName, HeaderValue},
    },
    service::Pipeline,
    url::Url,
    util::{ByteString, Bytes},
    web::test::{TestRequest, read_body},
};

use super::runtime::fail;

/// A request: its method, its target, each line of its header section and
/// its body as a sequence of chunks.
#[derive(Clone, Debug)]
pub struct Call {
    pub method: &'static str,
    pub target: String,
    /// Header lines in order: a name and the bytes of its value.
    pub headers: Vec<(String, Vec<u8>)>,
    /// The chunks of the body, in order. No chunks and one empty chunk
    /// differ on the wire: see `super::wire::request`.
    pub body: Vec<Vec<u8>>,
}

impl Default for Call {
    /// `GET /` without header lines and without a body.
    fn default() -> Self {
        Self {
            method: "GET",
            target: "/".to_owned(),
            headers: Vec::new(),
            body: Vec::new(),
        }
    }
}

impl Call {
    pub fn get(target: impl Into<String>) -> Self {
        Self {
            target: target.into(),
            ..Self::default()
        }
    }

    pub fn post(target: impl Into<String>) -> Self {
        Self {
            method: "POST",
            target: target.into(),
            ..Self::default()
        }
    }

    pub fn head(target: impl Into<String>) -> Self {
        Self {
            method: "HEAD",
            target: target.into(),
            ..Self::default()
        }
    }

    /// Adds a header line after the ones the call has.
    pub fn header(mut self, name: &str, value: impl AsRef<[u8]>) -> Self {
        self.headers
            .push((name.to_owned(), value.as_ref().to_vec()));
        self
    }

    /// Replaces the body with `chunks`.
    pub fn body<C: Into<Vec<u8>>>(mut self, chunks: impl IntoIterator<Item = C>) -> Self {
        self.body = chunks.into_iter().map(Into::into).collect();
        self
    }
}

/// The status, the reason phrase and the header lines of a response. Names
/// are lower case, and the values of one name keep their order. The order
/// between different names is the order of the wire on a wire stand, and in
/// process, where the header map of a response has no order, the byte order
/// of the names.
#[derive(Clone, Debug)]
pub struct Head {
    pub status: u16,
    /// The reason phrase: on a wire stand, the one of the status line; in
    /// process, `ResponseHead::reason` of the response.
    pub reason: String,
    pub headers: Vec<(String, Vec<u8>)>,
}

impl Head {
    /// The values of the lines of `name`, in order.
    pub fn values(&self, name: &str) -> Vec<&[u8]> {
        self.headers
            .iter()
            .filter(|(line, _)| line.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_slice())
            .collect()
    }

    /// The values of the lines of `name`, in order, each read from its
    /// bytes, with invalid UTF-8 replaced.
    pub fn lines(&self, name: &str) -> Vec<String> {
        self.values(name).into_iter().map(text).collect()
    }

    /// The lines of `name`, read as [`Head::lines`] reads them: `None`
    /// without a line, the value of its one line, or the values of its
    /// lines joined by a line feed, which no field value holds.
    pub fn field(&self, name: &str) -> Option<String> {
        joined(self.lines(name))
    }

    /// Each line of the head, ordered and read as [`fields`] orders and
    /// reads the lines of a map.
    pub fn fields(&self) -> Vec<(String, String)> {
        texts(by_name(self.headers.clone()))
    }
}

/// The values of the lines of `name` in `headers`, in order, each read from
/// its bytes, with invalid UTF-8 replaced.
pub fn field_lines(headers: &HeaderMap, name: impl AsRef<str>) -> Vec<String> {
    headers
        .get_all(name.as_ref())
        .map(|value| text(value.as_bytes()))
        .collect()
}

/// The lines of `name` in `headers`, read and joined as [`Head::field`]
/// reads and joins them.
pub fn field(headers: &HeaderMap, name: impl AsRef<str>) -> Option<String> {
    joined(field_lines(headers, name))
}

/// The comma-separated elements of all lines of `name` in `headers`, read
/// as [`field_lines`] reads them, in order, with the spaces and tabs around
/// them removed. An empty element is the member `""`.
pub fn field_members(headers: &HeaderMap, name: impl AsRef<str>) -> Vec<String> {
    split_members(&field_lines(headers, name))
}

/// Each line of `headers`: its name and the value read as [`field_lines`]
/// reads it. The names are in byte order, and the lines of one name keep
/// their order.
pub fn fields(headers: &HeaderMap) -> Vec<(String, String)> {
    texts(by_name(header_lines(headers)))
}

/// The text of `value`, read from its bytes, with invalid UTF-8 replaced.
pub fn value_text(value: &HeaderValue) -> String {
    text(value.as_bytes())
}

/// `None` without a line, the one line, or the lines joined by a line feed.
fn joined(lines: Vec<String>) -> Option<String> {
    (!lines.is_empty()).then(|| lines.join("\n"))
}

/// `lines` with the names in byte order and the lines of one name in their
/// order.
fn by_name(mut lines: Vec<(String, Vec<u8>)>) -> Vec<(String, Vec<u8>)> {
    lines.sort_by(|(left, _), (right, _)| left.cmp(right));
    lines
}

/// `lines` in their order, each value read from its bytes.
fn texts(lines: Vec<(String, Vec<u8>)>) -> Vec<(String, String)> {
    lines
        .into_iter()
        .map(|(name, value)| (name, text(&value)))
        .collect()
}

/// Each line of `headers`: its name and the bytes of its value.
fn header_lines(headers: &HeaderMap) -> Vec<(String, Vec<u8>)> {
    headers
        .iter()
        .map(|(name, value)| (name.as_str().to_owned(), value.as_bytes().to_vec()))
        .collect()
}

/// A complete response.
#[derive(Clone, Debug)]
pub struct Snapshot {
    pub head: Head,
    pub body: Vec<u8>,
}

/// Calls `service` in process with `call` and reads the response whole.
///
/// The service gets the method, the target, each header line and each chunk
/// of the body as a chunk of its payload. A call has no version and no
/// framing here.
///
/// # Panics
///
/// Fails the leaf through `super::runtime::fail`, with a message that names
/// what the stand cannot deliver, when the method is not a valid method
/// name, when `ntex::url::Url::parse_target` refuses the target, or when a header line is
/// not a valid name and value; such a call exists only on a wire stand. Panics as
/// [`answer`] does.
pub async fn call<E>(service: &Pipeline<Request, Response, E>, call: Call) -> Snapshot
where
    E: std::fmt::Debug + 'static,
{
    let method = Method::from_bytes(call.method.as_bytes())
        .unwrap_or_else(|_| refuse(format!("the method {:?}", call.method)));
    if Url::parse_target(ByteString::from(call.target.as_str())).is_err() {
        refuse(format!("the target {:?}", call.target));
    }
    let mut request = TestRequest::default().method(method).uri(&call.target);
    for (name, value) in &call.headers {
        let (Ok(name), Ok(value)) = (
            HeaderName::from_bytes(name.as_bytes()),
            HeaderValue::from_bytes(value),
        ) else {
            refuse(format!(
                "the header line {name:?}: {:?}",
                String::from_utf8_lossy(value)
            ))
        };
        request = request.header(name, value);
    }
    let mut request = request.to_request();
    let chunks = call
        .body
        .into_iter()
        .map(|chunk| Ok(Bytes::from(chunk)))
        .collect::<Vec<_>>();
    drop(request.replace_payload(Payload::from_stream(stream::iter(chunks))));
    answer(service, request).await
}

/// What a service took of the body of [`answered_to_a_body`] by the time it
/// returned its response, how often the body was polled after that, and
/// whether it was still held once the response was read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Taken {
    /// The chunks that the body yielded.
    pub chunks: usize,
    /// Whether the body was polled after its last chunk and reported its end.
    pub end: bool,
    /// The polls of the body after the service returned its response, until
    /// the body of the response was read to its end.
    pub after_the_answer: usize,
    /// Whether the body still existed when the response had been read to
    /// its end, so that whatever held it could still poll it.
    pub kept: bool,
}

impl Taken {
    pub const NOTHING: Self = Self::left_after(0);

    /// Each of `chunks` chunks and the end.
    pub const fn whole(chunks: usize) -> Self {
        Self {
            chunks,
            end: true,
            after_the_answer: 0,
            kept: false,
        }
    }

    /// `chunks` chunks, and not the end.
    pub const fn left_after(chunks: usize) -> Self {
        Self {
            chunks,
            end: false,
            after_the_answer: 0,
            kept: false,
        }
    }
}

/// Calls `service` in process with `request`, whose body it replaces with
/// `chunks` chunks of 16 bytes, reads the response whole, and returns it with
/// what the service took of that body before it returned the response, how
/// often the body was polled while the response was read, and whether the
/// body still existed then.
///
/// # Panics
///
/// Panics when the service fails or the body of the response fails.
pub async fn answered_to_a_body<E>(
    service: &Pipeline<Request, Response, E>,
    mut request: Request,
    chunks: usize,
) -> (Snapshot, Taken)
where
    E: std::fmt::Debug + 'static,
{
    let taken = Rc::new(Cell::new(Taken::NOTHING));
    let polls = Rc::new(Cell::new(0_usize));
    let (yielded, polled) = (Rc::clone(&taken), Rc::clone(&polls));
    let body = stream::poll_fn(move |_| {
        polled.set(polled.get() + 1);
        let mut now = yielded.get();
        if now.chunks == chunks {
            now.end = true;
            yielded.set(now);
            return Poll::Ready(None);
        }
        now.chunks += 1;
        yielded.set(now);
        Poll::Ready(Some(Ok::<_, ntex::http::error::PayloadError>(Bytes::from(
            vec![b'a'; 16],
        ))))
    });
    drop(request.replace_payload(Payload::from_stream(body)));
    let response = service
        .call(request)
        .await
        .expect("the service answers the call");
    let mut answered = taken.get();
    let before = polls.get();
    let snapshot = snapshot(response).await;
    answered.after_the_answer = polls.get() - before;
    answered.kept = Rc::strong_count(&taken) > 1;
    (snapshot, answered)
}

/// Calls `service` in process with `request` and reads the response whole.
///
/// # Panics
///
/// Panics when the service fails or the body of the response fails.
pub async fn answer<E>(service: &Pipeline<Request, Response, E>, request: Request) -> Snapshot
where
    E: std::fmt::Debug + 'static,
{
    let response = service
        .call(request)
        .await
        .expect("the service answers the call");
    snapshot(response).await
}

/// `response`, read whole.
async fn snapshot(response: Response) -> Snapshot {
    let status = response.status().as_u16();
    let reason = response.head().reason().to_owned();
    let headers = by_name(header_lines(response.headers()));
    let body = read_body(response).await.to_vec();
    Snapshot {
        head: Head {
            status,
            reason,
            headers,
        },
        body,
    }
}

fn refuse(what: String) -> ! {
    fail(format!(
        "the in-process stand delivers a method, a target that parses as a request target, valid header lines and body chunks; it cannot deliver {what}"
    ))
}

/// The text of `bytes`, with invalid UTF-8 replaced.
fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn verdict(holds: bool, message: impl FnOnce() -> String) -> AssertionResult {
    if holds {
        Ok(())
    } else {
        Err(AssertionError::new(vec![message()]))
    }
}

/// The status is `expected`.
pub fn have_status(expected: u16) -> impl Fn(&Snapshot) -> AssertionResult {
    move |snapshot| {
        let actual = snapshot.head.status;
        verdict(actual == expected, || {
            format!("expected the status {expected}, got {actual}")
        })
    }
}

/// `None`: no line of `name`. `Some(value)`: exactly one line of `name`,
/// whose value is `value`.
pub fn have_header(
    name: &'static str,
    expected: Option<&'static str>,
) -> impl Fn(&Snapshot) -> AssertionResult {
    move |snapshot| {
        let actual = snapshot.head.lines(name);
        let wanted: Vec<String> = expected.iter().map(|value| (*value).to_owned()).collect();
        verdict(actual == wanted, || {
            format!("expected {name}: {expected:?}, got the lines {actual:?}")
        })
    }
}

/// The lines of `name` have the values `expected`, in this order.
pub fn have_header_lines(
    name: &'static str,
    expected: &'static [&'static str],
) -> impl Fn(&Snapshot) -> AssertionResult {
    move |snapshot| {
        let actual = snapshot.head.lines(name);
        verdict(actual == expected, || {
            format!("expected the lines of {name} {expected:?}, got {actual:?}")
        })
    }
}

/// The members of the list field `name`, the comma-separated elements of
/// all its lines with the spaces and tabs around them removed, are
/// `expected` in any order. An empty element is the member `""`, since a
/// sender does not generate empty elements of a list (RFC 9110, section
/// 5.6.1.1), so `&[]` holds only when the field has no line.
///
/// The area of this assertion: list fields whose members are tokens
/// ([`is_token`]), such as `vary`. A comma inside a quoted string, a
/// comment or a parameter does not separate members, and such members are
/// not tokens.
///
/// # Panics
///
/// Fails the leaf through `super::runtime::fail` when a non-empty element
/// of the lines is not a token.
pub fn have_header_members(
    name: &'static str,
    expected: &'static [&'static str],
) -> impl Fn(&Snapshot) -> AssertionResult {
    move |snapshot| {
        let mut actual = members(snapshot, name);
        let mut wanted: Vec<&str> = expected.to_vec();
        actual.sort();
        wanted.sort_unstable();
        verdict(actual == wanted, || {
            format!("expected the members of {name} {expected:?} in any order, got {actual:?}")
        })
    }
}

/// The members of the list field `name`, read as [`have_header_members`]
/// reads them, are the field names `expected`, in this order. A field name
/// compares without regard to ASCII case (RFC 9110, section 5.1).
///
/// The area of this assertion: list fields whose members are field names,
/// such as `vary` (RFC 9110, section 12.5.5).
///
/// # Panics
///
/// As [`have_header_members`].
pub fn have_field_names(
    name: &'static str,
    expected: &'static [&'static str],
) -> impl Fn(&Snapshot) -> AssertionResult {
    move |snapshot| {
        let actual = members(snapshot, name);
        let same = actual.len() == expected.len()
            && actual
                .iter()
                .zip(expected)
                .all(|(member, wanted)| member.eq_ignore_ascii_case(wanted));
        verdict(same, || {
            format!("expected the field names of {name} {expected:?} in this order, got {actual:?}")
        })
    }
}

/// The comma-separated elements of all lines of the list field `name`, in
/// order, with the spaces and tabs around them removed.
///
/// # Panics
///
/// Fails the leaf through `super::runtime::fail` when a non-empty element
/// is not a token.
fn members(snapshot: &Snapshot, name: &str) -> Vec<String> {
    let values = snapshot.head.lines(name);
    let members = split_members(&values);
    if !members
        .iter()
        .all(|member| member.is_empty() || is_token(member))
    {
        fail(format!(
            "the assertion of the members of a list field reads lists whose members are tokens; revisit it for the lines of {name} {values:?}"
        ));
    }
    members
}

/// The comma-separated elements of `lines`, in order, with the spaces and
/// tabs around them removed.
fn split_members(lines: &[String]) -> Vec<String> {
    lines
        .iter()
        .flat_map(|line| line.split(','))
        .map(|member| member.trim_matches([' ', '\t']).to_owned())
        .collect()
}

/// The body is `expected`.
pub fn have_body(expected: &'static str) -> impl Fn(&Snapshot) -> AssertionResult {
    move |snapshot| {
        verdict(snapshot.body == expected.as_bytes(), || {
            format!(
                "expected the body {expected:?}, got {:?}",
                text(&snapshot.body)
            )
        })
    }
}

/// The body contains `expected`.
pub fn contain(expected: &'static str) -> impl Fn(&Snapshot) -> AssertionResult {
    move |snapshot| {
        let body = text(&snapshot.body);
        verdict(body.contains(expected), || {
            format!("expected the body to contain {expected:?}, got {body:?}")
        })
    }
}

/// The body does not contain `unexpected`.
pub fn omit(unexpected: &'static str) -> impl Fn(&Snapshot) -> AssertionResult {
    move |snapshot| {
        let body = text(&snapshot.body);
        verdict(!body.contains(unexpected), || {
            format!("expected the body to omit {unexpected:?}, got {body:?}")
        })
    }
}

/// Whether `text` is a token of HTTP (`1*tchar`, RFC 9110, section 5.6.2):
/// one or more ASCII letters, digits and characters of
/// ``!#$%&'*+-.^_`|~``.
fn is_token(text: &str) -> bool {
    !text.is_empty()
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte))
}
