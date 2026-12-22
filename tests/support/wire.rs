//! HTTP/1 on the wire: the bytes of a request, [`request`], and two peers
//! that read what a server writes back, [`TcpPeer`] over a real socket and
//! [`MemoryPeer`] over the transport of `ntex::io::testing`. [`server`]
//! starts a server of `ntex::web::test` on a real socket.
//!
//! A peer reads a response with [`framed`], the one reader of whole HTTP/1
//! responses of this module, the head and the first chunk of a chunked
//! response with [`TcpPeer::first_chunk`], and the bytes of a whole
//! connection with [`ended`], or as received with
//! [`TcpPeer::read_bytes_to_end`]. `httparse` reads the response heads and the
//! chunk sizes. A peer reads a unit, a response or a WebSocket frame, through
//! its `next`, which takes a reader of a unit at the start of the bytes it has
//! not handed out: [`framed`] here, and the reader of frames of `super::ws`.
//!
//! A stand refuses what it cannot deliver or read: it fails the leaf through
//! `super::runtime::fail` with a message that names the area it is written
//! for, and that area is to be revisited when a leaf needs more.

use std::{
    fmt,
    io::{ErrorKind, Read, Write},
    net::{Shutdown, SocketAddr, TcpListener, TcpStream},
    time::Duration,
};

use socket2::{Domain, Protocol, Socket, Type};

use ntex::{
    SharedCfg,
    error::IntoFailure,
    http::{HttpService, HttpServiceConfig, KeepAlive, Method, Request, Response, ResponseError},
    io::{Io, IoConfig, testing::IoTest},
    rt::System,
    service::{IntoServiceFactory, Pipeline, ServiceFactory},
    time::Seconds,
    url::Authority,
    web::{WebAppConfig, test},
};

use super::{
    http::{Call, Head},
    runtime::{fail, no_progress, settle, step_deadline, within},
};

/// The HTTP version of a request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Version {
    Http10,
    Http11,
}

/// How a request delimits its body.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Framing {
    ContentLength,
    Chunked,
}

/// The bytes of `call` on the wire, with `version` and `framing`, as
/// [`request_with_host_lines_as_given`] writes them, for a call that has one
/// valid `host` line, or none in HTTP/1.0 (RFC 9112, section 3.2).
///
/// # Panics
///
/// Fails the leaf through `super::runtime::fail` for a call with other
/// `host` lines, and where [`request_with_host_lines_as_given`] does.
pub fn request(call: &Call, version: Version, framing: Framing) -> Vec<u8> {
    let hosts: Vec<&[u8]> = call
        .headers
        .iter()
        .filter(|(name, _)| name.eq_ignore_ascii_case("host"))
        .map(|(_, value)| value.as_slice())
        .collect();
    match (hosts.as_slice(), version) {
        ([], Version::Http10) => {}
        ([], Version::Http11) => refuse_the_host_lines("no host line"),
        ([host], _) if is_a_host(host) => {}
        ([_], _) => {
            refuse_the_host_lines("a host line whose value is not a host with an optional port")
        }
        _ => refuse_the_host_lines("several host lines"),
    }
    request_with_host_lines_as_given(call, version, framing)
}

/// The bytes of `call` on the wire, with `version` and `framing`, for a leaf
/// about the `host` line: any number of those lines, with any value.
///
/// The request line is the method, the target and the version; the header
/// lines follow as the call has them, and the framing adds its own line.
/// With [`Framing::ContentLength`], a call without chunks has no body and no
/// `content-length` line, and a call with one chunk, empty or not, has that
/// chunk as its body and its length as `content-length`. With
/// [`Framing::Chunked`], each chunk is a chunk of a `transfer-encoding:
/// chunked` body, which the last chunk, of size zero, ends.
///
/// # Panics
///
/// Fails the leaf through `super::runtime::fail` when the stand cannot
/// deliver the call: several chunks with [`Framing::ContentLength`], whose
/// boundaries would not reach the server; an empty chunk with
/// [`Framing::Chunked`], which would end the body; [`Framing::Chunked`]
/// with [`Version::Http10`], which has no chunked coding; and a header line
/// of the call named `content-length` or `transfer-encoding`, which the
/// framing writes.
pub fn request_with_host_lines_as_given(
    call: &Call,
    version: Version,
    framing: Framing,
) -> Vec<u8> {
    if call.headers.iter().any(|(name, _)| {
        name.eq_ignore_ascii_case("content-length")
            || name.eq_ignore_ascii_case("transfer-encoding")
    }) {
        refuse("a framing header line of the call, which the framing writes");
    }
    if (framing, version) == (Framing::Chunked, Version::Http10) {
        refuse("a chunked body in HTTP/1.0");
    }
    let version = match version {
        Version::Http10 => "HTTP/1.0",
        Version::Http11 => "HTTP/1.1",
    };
    let mut bytes = format!("{} {} {version}\r\n", call.method, call.target).into_bytes();
    for (name, value) in &call.headers {
        bytes.extend_from_slice(name.as_bytes());
        bytes.extend_from_slice(b": ");
        bytes.extend_from_slice(value);
        bytes.extend_from_slice(b"\r\n");
    }
    match framing {
        Framing::ContentLength => match call.body.as_slice() {
            [] => bytes.extend_from_slice(b"\r\n"),
            [chunk] => {
                bytes.extend_from_slice(
                    format!("content-length: {}\r\n\r\n", chunk.len()).as_bytes(),
                );
                bytes.extend_from_slice(chunk);
            }
            _ => refuse(
                "several chunks with a content-length: their boundaries would not reach the server",
            ),
        },
        Framing::Chunked => {
            if call.body.iter().any(Vec::is_empty) {
                refuse("an empty chunk, which would end the body");
            }
            bytes.extend_from_slice(b"transfer-encoding: chunked\r\n\r\n");
            for chunk in &call.body {
                bytes.extend_from_slice(format!("{:x}\r\n", chunk.len()).as_bytes());
                bytes.extend_from_slice(chunk);
                bytes.extend_from_slice(b"\r\n");
            }
            bytes.extend_from_slice(b"0\r\n\r\n");
        }
    }
    bytes
}

/// Whether `value` is a host with an optional port (RFC 9112, section 3.2).
fn is_a_host(value: &[u8]) -> bool {
    std::str::from_utf8(value)
        .ok()
        .and_then(|value| Authority::new(value).ok())
        .is_some_and(|authority| authority.userinfo().is_none() && !authority.host().is_empty())
}

fn refuse_the_host_lines(what: &str) -> ! {
    fail(format!(
        "the wire stand writes one valid host line; the call has {what}, which only \
         wire::request_with_host_lines_as_given writes, for a leaf about that line"
    ))
}

fn refuse(what: &str) -> ! {
    fail(format!(
        "the wire stand delivers each chunk of a call by its framing; it cannot deliver {what}"
    ))
}

/// One response, read up to the boundary its framing defines.
#[derive(Debug)]
pub struct Framed {
    pub head: Head,
    pub body: Body,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Body {
    /// The method of the request or the status forbids a body (HEAD, 1xx,
    /// 204, 304): nothing past the head was read.
    Forbidden,
    /// The body, its chunks joined when it was chunked.
    Complete(Vec<u8>),
}

/// How a connection ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    /// The peer closed it in order (FIN).
    Eof,
    /// A read returned an error that [`is_reset`] takes for a reset, such
    /// as the one of a reset (RST) of the peer.
    Reset,
}

/// What a connection carried until it ended, from the bytes that no
/// response read before took.
#[derive(Debug)]
pub struct Ended {
    /// The number of bytes of the request that the socket took before a
    /// write failed; `None` when it took all of them.
    pub write_stopped_at: Option<usize>,
    /// The first response head; `None` when the connection carried no bytes.
    pub head: Option<Head>,
    /// Every byte that followed the first response head, as received.
    pub after_head: Vec<u8>,
    /// The number of positions in the bytes at which [`is_status_line`]
    /// takes what begins there for a status line.
    pub status_lines: usize,
    pub end: End,
}

/// The number of header lines that a response head may have.
const HEADER_LINES: usize = 64;

/// How the body of a response is delimited, as [`delimiter`] reads it
/// (RFC 9112, section 6.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Delimiter {
    /// The status forbids a body: [`forbids_a_body`] holds for it.
    ForbiddenByTheStatus,
    /// The method of the request forbids a body: HEAD.
    ForbiddenByTheMethod,
    /// One `content-length` line, with this length.
    Length(usize),
    /// One `transfer-encoding: chunked` line and no `content-length` line.
    Chunked,
    /// Neither line: the end of the connection.
    Close,
}

/// Whether a response with the status `status` has no body, whatever its
/// lines: 1xx, 204 and 304 (RFC 9112, section 6.3).
pub fn forbids_a_body(status: u16) -> bool {
    matches!(status, 100..=199 | 204 | 304)
}

/// How the body of the response with `head` to a request with the method
/// `method` is delimited: by the first of these that holds, the status, the
/// method, and the `content-length` and `transfer-encoding` lines; `Err`
/// names a head outside the area of this reading.
///
/// The area of this reading: a status for which [`forbids_a_body`] holds,
/// a method that forbids a body (`HEAD` spelled as [`Method::HEAD`] spells it,
/// since a method is case-sensitive; any other method, valid or not, does
/// not), one `content-length` line whose value is decimal digits only
/// (`1*DIGIT`) and within the range of `usize` and no `transfer-encoding`
/// line, one `transfer-encoding` line whose value is `chunked` in any case
/// and no `content-length` line, or neither line.
pub fn delimiter(head: &Head, method: &str) -> Result<Delimiter, &'static str> {
    if forbids_a_body(head.status) {
        return Ok(Delimiter::ForbiddenByTheStatus);
    }
    if method == Method::HEAD.as_str() {
        return Ok(Delimiter::ForbiddenByTheMethod);
    }
    match (
        head.values("content-length").as_slice(),
        head.values("transfer-encoding").as_slice(),
    ) {
        ([length], []) => Some(*length)
            .filter(|digits| !digits.is_empty() && digits.iter().all(u8::is_ascii_digit))
            .and_then(|digits| std::str::from_utf8(digits).ok()?.parse::<usize>().ok())
            .map(Delimiter::Length)
            .ok_or("a content-length that is not decimal digits within the range of usize"),
        ([], [coding]) if coding.eq_ignore_ascii_case(b"chunked") => Ok(Delimiter::Chunked),
        ([], []) => Ok(Delimiter::Close),
        _ => Err("this combination of content-length and transfer-encoding"),
    }
}

/// Reads the response to `call` at the start of `bytes`: `Some` of the
/// response and the number of bytes it takes, or `None` when `bytes` ends
/// before the response does.
///
/// The area of this reader: a head that `httparse` reads with at most
/// `HEADER_LINES` header lines, and a body whose [`delimiter`] for the
/// method of `call` is not [`Delimiter::Close`], without trailer fields when
/// it is chunked. It reads no further than the end of the response.
///
/// # Panics
///
/// Fails the leaf through `super::runtime::fail` on bytes outside that
/// area, such as a body delimited by the end of the connection.
pub fn framed(bytes: &[u8], call: &Call) -> Option<(Framed, usize)> {
    let (head, head_length) = framed_head(bytes)?;
    let rest = &bytes[head_length..];
    let (body, body_length) = match delimiter(&head, call.method) {
        Err(what) => outside(what, bytes),
        Ok(Delimiter::ForbiddenByTheStatus | Delimiter::ForbiddenByTheMethod) => {
            return Some((
                Framed {
                    head,
                    body: Body::Forbidden,
                },
                head_length,
            ));
        }
        Ok(Delimiter::Length(length)) => {
            if rest.len() < length {
                return None;
            }
            (rest[..length].to_vec(), length)
        }
        Ok(Delimiter::Chunked) => dechunked(rest, bytes)?,
        Ok(Delimiter::Close) => outside("a body delimited by the end of the connection", bytes),
    };
    Some((
        Framed {
            head,
            body: Body::Complete(body),
        },
        head_length + body_length,
    ))
}

/// The body of a chunked message at the start of `rest` and the number of
/// bytes it takes, or `None` when `rest` ends before it does. `bytes` is the
/// whole response, for the message of a refusal.
///
/// # Panics
///
/// Fails the leaf through `super::runtime::fail` on chunks outside the area
/// of [`framed`]: an invalid chunk size, a size too large to address, a
/// chunk longer than its size, or trailer fields.
pub fn dechunked(rest: &[u8], bytes: &[u8]) -> Option<(Vec<u8>, usize)> {
    let mut body = Vec::new();
    let mut at = 0;
    loop {
        match chunk(&rest[at..], bytes)? {
            (Chunk::Data(data), length) => {
                body.extend_from_slice(data);
                at += length;
            }
            (Chunk::Last, length) => return Some((body, at + length)),
        }
    }
}

/// A chunk of a chunked body, as [`chunk`] reads it.
enum Chunk<'a> {
    /// A chunk of data, without its size line and its line end.
    Data(&'a [u8]),
    /// The last chunk, of size zero, without trailer fields.
    Last,
}

/// The chunk at the start of `rest` and the number of bytes it takes, or
/// `None` when `rest` ends before it does. `bytes` is the whole response,
/// for the message of a refusal.
///
/// # Panics
///
/// Fails the leaf through `super::runtime::fail` on the chunks that
/// [`dechunked`] refuses.
fn chunk<'a>(rest: &'a [u8], bytes: &[u8]) -> Option<(Chunk<'a>, usize)> {
    let (size_length, size) = match httparse::parse_chunk_size(rest) {
        Ok(httparse::Status::Complete(found)) => found,
        Ok(httparse::Status::Partial) => return None,
        Err(httparse::InvalidChunkSize) => outside("an invalid chunk size", bytes),
    };
    if size == 0 {
        return match rest.get(size_length..size_length + 2) {
            None => None,
            Some(b"\r\n") => Some((Chunk::Last, size_length + 2)),
            Some(_) => outside("trailer fields", bytes),
        };
    }
    let end = usize::try_from(size)
        .ok()
        .and_then(|size| size_length.checked_add(size)?.checked_add(2))
        .unwrap_or_else(|| outside("a chunk this large", bytes));
    let Some(data) = rest.get(size_length..end)?.strip_suffix(b"\r\n") else {
        outside("a chunk longer than its size", bytes)
    };
    Some((Chunk::Data(data), end))
}

/// Reads the head of the response to `call` at the start of `bytes` and the
/// first chunk of its chunked body: `Some` of the data of that chunk, or
/// `None` when `bytes` ends before that chunk does.
///
/// # Panics
///
/// Fails the leaf through `super::runtime::fail` on bytes outside the area of
/// [`framed`], and on a body that chunked coding does not delimit or whose
/// first chunk is the last one.
fn first_chunk(bytes: &[u8], call: &Call) -> Option<Vec<u8>> {
    let (head, head_length) = framed_head(bytes)?;
    let what = match delimiter(&head, call.method) {
        Ok(Delimiter::Chunked) => match chunk(&bytes[head_length..], bytes)? {
            (Chunk::Data(data), _) => return Some(data.to_vec()),
            (Chunk::Last, _) => "a chunked body without a chunk of data",
        },
        Ok(Delimiter::ForbiddenByTheStatus | Delimiter::ForbiddenByTheMethod) => {
            "a response without a body"
        }
        Ok(Delimiter::Length(_)) => "a body that a content-length delimits",
        Ok(Delimiter::Close) => "a body delimited by the end of the connection",
        Err(what) => outside(what, bytes),
    };
    fail(format!(
        "the wire stand reads the first chunk of responses whose body chunked coding delimits; revisit it for {what}: {:?}",
        String::from_utf8_lossy(bytes)
    ))
}

/// The head of the response at the start of `bytes` and the number of bytes
/// it takes, or `None` when `bytes` ends inside it.
///
/// # Panics
///
/// Fails the leaf through `super::runtime::fail` on bytes outside the area of
/// [`framed`].
fn framed_head(bytes: &[u8]) -> Option<(Head, usize)> {
    response_head(bytes).unwrap_or_else(|error| {
        outside(
            &format!("bytes that are not a response head ({error})"),
            bytes,
        )
    })
}

/// Reads `bytes`, all that a connection carried after the responses read
/// before, into an [`Ended`] with `write_stopped_at` and `end`.
///
/// The area of this reader: bytes that are empty or begin with a response
/// head that `httparse` reads with at most `HEADER_LINES` header lines.
///
/// # Panics
///
/// Fails the leaf through `super::runtime::fail` on bytes outside that
/// area.
fn ended(bytes: &[u8], write_stopped_at: Option<usize>, end: End) -> Ended {
    let (head, after_head) = if bytes.is_empty() {
        (None, Vec::new())
    } else {
        match response_head(bytes) {
            Ok(Some((head, length))) => (Some(head), bytes[length..].to_vec()),
            Ok(None) => outside_of_a_connection("bytes that end inside a response head", bytes),
            Err(error) => outside_of_a_connection(
                &format!("bytes that do not begin with a response head ({error})"),
                bytes,
            ),
        }
    };
    let status_lines = status_lines(bytes);
    Ended {
        write_stopped_at,
        head,
        after_head,
        status_lines,
        end,
    }
}

/// The head of the response at the start of `bytes` as `httparse` reads it
/// with at most `HEADER_LINES` header lines, with lower-case names, and the
/// number of bytes it takes: `Ok(None)` when `bytes` ends inside it, and the
/// error of `httparse` when they are not a response head.
fn response_head(bytes: &[u8]) -> Result<Option<(Head, usize)>, httparse::Error> {
    let mut lines = [httparse::EMPTY_HEADER; HEADER_LINES];
    let mut response = httparse::Response::new(&mut lines);
    let httparse::Status::Complete(length) = response.parse(bytes)? else {
        return Ok(None);
    };
    let head = Head {
        status: response.code.expect("a complete head has a status"),
        reason: response
            .reason
            .expect("a complete head has a reason phrase")
            .to_owned(),
        headers: response
            .headers
            .iter()
            .map(|line| (line.name.to_ascii_lowercase(), line.value.to_vec()))
            .collect(),
    };
    Ok(Some((head, length)))
}

/// The number of positions in `bytes` at which [`is_status_line`] takes what
/// begins there for a status line.
pub fn status_lines(bytes: &[u8]) -> usize {
    (0..bytes.len())
        .filter(|at| is_status_line(&bytes[*at..]))
        .count()
}

/// Whether `bytes` begins with a status line: its first line is not empty,
/// and `httparse` reads it as the status line of a response through its end,
/// whatever follows it.
pub fn is_status_line(bytes: &[u8]) -> bool {
    if matches!(bytes.first(), None | Some(b'\r' | b'\n')) {
        return false;
    }
    let mut lines = [httparse::EMPTY_HEADER; HEADER_LINES];
    let mut response = httparse::Response::new(&mut lines);
    let _ = response.parse(bytes);
    response.reason.is_some()
}

fn outside(what: &str, bytes: &[u8]) -> ! {
    fail(format!(
        "the wire stand reads responses whose head httparse reads and whose body the request or the status forbids, one content-length delimits or chunked coding without trailer fields delimits; revisit it for {what}: {:?}",
        String::from_utf8_lossy(bytes)
    ))
}

fn outside_of_a_connection(what: &str, bytes: &[u8]) -> ! {
    fail(format!(
        "the wire stand reads connections whose bytes are empty or begin with a response head that httparse reads; revisit it for {what}: {:?}",
        String::from_utf8_lossy(bytes)
    ))
}

/// Starts a server of `ntex::web::test` for the app of `factory`, configured
/// as `ntex::web::test::server` configures it except that its HTTP service
/// has no keep-alive timer and no timer for reading a request head. So the
/// server closes no HTTP/1 connection for the time it waits for a request.
#[allow(
    clippy::disallowed_methods,
    reason = "the one start of a server of ntex::web::test, which the clippy.toml files of ci/clippy-library-tests and ci/clippy-integration-tests disallow elsewhere"
)]
pub fn server<F, I, Sf>(factory: F) -> test::TestServer
where
    F: AsyncFn(&()) -> I + Send + Clone + 'static,
    I: IntoServiceFactory<Sf, (), Request>,
    Sf: ServiceFactory<(), Request> + 'static,
    Sf::Res: Into<Response>,
    Sf::Error: ResponseError + 'static,
    Sf::InitError: fmt::Debug,
{
    let listener = TcpListener::bind("127.0.0.1:0").expect("a loopback port binds");
    let address = listener
        .local_addr()
        .expect("a bound listener has an address");
    let configuration = SharedCfg::new("WEB-SRV")
        .add(IoConfig::new())
        .add(
            HttpServiceConfig::new()
                .set_keepalive(KeepAlive::Os)
                .set_client_timeout(Seconds::ZERO),
        )
        .add(WebAppConfig::with(
            System::current().name(),
            false,
            address,
            address.to_string(),
        ));
    test::server_with(
        test::config().listener(listener).server_cfg(configuration),
        factory,
    )
}

/// A client on a real TCP connection: how it ends, by FIN or RST, and what
/// happens to unread data come from the kernel.
///
/// It blocks the thread that drives it. Its connect waits at most the step
/// deadline of `super::runtime` at that time, which the socket takes as the
/// timeout of its reads and writes before it connects. Before a read or a
/// write, the peer gives the socket the step deadline at that time as the
/// timeout of that operation, with [`timeout_after`]. A connect, read or
/// write that reaches its timeout fails the leaf with the name of its step
/// and that timeout.
pub struct TcpPeer {
    socket: TcpStream,
    /// Bytes read from the socket that neither [`TcpPeer::next`] nor
    /// [`TcpPeer::read_bytes_to_end`] has taken yet.
    unread: Vec<u8>,
    /// The timeout of the reads of the socket.
    read_timeout: Duration,
    /// The timeout of the writes of the socket.
    write_timeout: Duration,
}

/// The size of one read from a socket.
const READ_SIZE: usize = 16 * 1024;

impl TcpPeer {
    pub fn connect(address: SocketAddr) -> Self {
        let deadline = step_deadline();
        let socket = Socket::new(
            Domain::for_address(address),
            Type::STREAM,
            Some(Protocol::TCP),
        )
        .expect("a TCP socket opens");
        socket
            .set_read_timeout(Some(deadline))
            .expect("a socket that is not connected takes a read timeout");
        socket
            .set_write_timeout(Some(deadline))
            .expect("a socket that is not connected takes a write timeout");
        socket
            .connect_timeout(&address.into(), deadline)
            .unwrap_or_else(|error| match error.kind() {
                ErrorKind::TimedOut | ErrorKind::WouldBlock => {
                    no_progress("the connection to the peer", deadline)
                }
                _ => panic!("cannot connect to {address}: {error}"),
            });
        Self {
            socket: socket.into(),
            unread: Vec::new(),
            read_timeout: deadline,
            write_timeout: deadline,
        }
    }

    /// Writes `bytes`: `Err` of the number of bytes the socket took when a
    /// write failed with `BrokenPipe` or with an error that [`is_reset`]
    /// takes for a reset.
    pub fn send(&mut self, bytes: &[u8]) -> Result<(), usize> {
        let socket = &self.socket;
        self.write_timeout = timeout_after(self.write_timeout, step_deadline(), |deadline| {
            socket.set_write_timeout(Some(deadline))
        });
        let mut written = 0;
        while written < bytes.len() {
            match self.socket.write(&bytes[written..]) {
                Ok(0) => return Err(written),
                Ok(count) => written += count,
                Err(error) => match error.kind() {
                    ErrorKind::Interrupted => {}
                    _ if error.kind() == ErrorKind::BrokenPipe || is_reset(&error) => {
                        return Err(written);
                    }
                    ErrorKind::TimedOut | ErrorKind::WouldBlock => {
                        no_progress("the write to the peer", self.write_timeout)
                    }
                    _ => panic!("cannot write to the peer: {error}"),
                },
            }
        }
        Ok(())
    }

    /// Closes the writing side of the connection.
    pub fn finish_writing(&mut self) {
        match self.socket.shutdown(Shutdown::Write) {
            Ok(()) => {}
            Err(error) if error.kind() == ErrorKind::NotConnected => {}
            Err(error) => panic!("cannot close the writing side: {error}"),
        }
    }

    /// Resets the connection: closes the socket with a linger of zero, so
    /// that it ends with RST instead of FIN.
    pub fn reset(self) {
        socket2::SockRef::from(&self.socket)
            .set_linger(Some(Duration::ZERO))
            .expect("a connected socket takes a linger of zero");
    }

    /// Reads the response to `call`, which was sent, with [`framed`], as the
    /// named step `the response`. The bytes after it stay for the next read
    /// of the peer, such as the next response or [`TcpPeer::read_to_end`].
    ///
    /// # Panics
    ///
    /// Fails the leaf through `super::runtime::fail` when the connection
    /// ends before the response does.
    pub fn response(&mut self, call: &Call) -> Framed {
        self.next("the response", |bytes| framed(bytes, call))
    }

    /// Reads, as the named step `the first chunk of the response`, until the
    /// bytes that no unit has taken yet hold the head of the response to
    /// `call`, which was sent, and the first chunk of its chunked body, and
    /// returns the data of that chunk. The bytes stay for the next read of
    /// the peer.
    ///
    /// # Panics
    ///
    /// Fails the leaf through `super::runtime::fail` when the connection
    /// ends before that chunk does, and on the bytes that [`first_chunk`]
    /// refuses.
    pub fn first_chunk(&mut self, call: &Call) -> Vec<u8> {
        self.next("the first chunk of the response", |bytes| {
            first_chunk(bytes, call).map(|data| (data, 0))
        })
    }

    /// Reads from the socket, as the named step `unit_name`, until `unit`
    /// reads a unit at the start of the bytes that no unit has taken yet,
    /// and returns that unit. `unit` returns the unit and the number of
    /// bytes it takes, which leave the unread bytes, or `None` when the
    /// bytes end before the unit does.
    ///
    /// # Panics
    ///
    /// Fails the leaf through `super::runtime::fail` when the connection
    /// ends before the unit does.
    pub(super) fn next<T>(
        &mut self,
        unit_name: &'static str,
        unit: impl Fn(&[u8]) -> Option<(T, usize)>,
    ) -> T {
        loop {
            if let Some((value, length)) = unit(&self.unread) {
                self.unread.drain(..length);
                return value;
            }
            if self.read(unit_name).is_some() {
                incomplete(unit_name, &self.unread);
            }
        }
    }

    /// Reads until the peer ends the connection and returns what it
    /// carried after the units that the peer read before, with `sent`,
    /// what [`TcpPeer::send`] returned for the request, as
    /// `write_stopped_at`. The bytes it returns do not stay for the next
    /// read of the peer.
    pub fn read_to_end(&mut self, sent: Result<(), usize>) -> Ended {
        let (bytes, end) = self.read_bytes_to_end();
        ended(&bytes, sent.err(), end)
    }

    /// Reads until the peer ends the connection and returns every byte that
    /// it carried after the units that the peer read before, as received,
    /// and how it ended. It reads no unit of those bytes, so it refuses
    /// none. The bytes it returns do not stay for the next read of the peer.
    pub fn read_bytes_to_end(&mut self) -> (Vec<u8>, End) {
        let end = loop {
            if let Some(end) = self.read("the end of the connection") {
                break end;
            }
        };
        (std::mem::take(&mut self.unread), end)
    }

    /// Reads once from the socket into `unread`, as the named step `step`:
    /// `None` when bytes came, and how the connection ended when it did.
    fn read(&mut self, step: &'static str) -> Option<End> {
        let socket = &self.socket;
        self.read_timeout = timeout_after(self.read_timeout, step_deadline(), |deadline| {
            socket.set_read_timeout(Some(deadline))
        });
        let mut buffer = [0; READ_SIZE];
        loop {
            match self.socket.read(&mut buffer) {
                Ok(0) => return Some(End::Eof),
                Ok(count) => {
                    self.unread.extend_from_slice(&buffer[..count]);
                    return None;
                }
                Err(error) => match error.kind() {
                    ErrorKind::Interrupted => {}
                    _ if is_reset(&error) => return Some(End::Reset),
                    ErrorKind::TimedOut | ErrorKind::WouldBlock => {
                        no_progress(step, self.read_timeout)
                    }
                    _ => panic!("cannot read from the peer: {error}"),
                },
            }
        }
    }
}

/// Whether `error`, which a read or a write of the socket of a [`TcpPeer`]
/// returned, says that the connection was reset: its kind is
/// `ConnectionReset` or `ConnectionAborted`, or, on Unix, its code is
/// `EPROTOTYPE`.
pub fn is_reset(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted
    ) || is_eprototype(error)
}

#[cfg(unix)]
fn is_eprototype(error: &std::io::Error) -> bool {
    rustix::io::Errno::from_io_error(error) == Some(rustix::io::Errno::PROTOTYPE)
}

#[cfg(not(unix))]
fn is_eprototype(_: &std::io::Error) -> bool {
    false
}

/// The timeout of an operation of a socket once `set` was asked to change
/// it from `current` to `deadline`: `set` is called only when the two
/// differ, and the timeout is `deadline` when `set` succeeded and `current`
/// when it failed, whatever the error. The operation that follows decides
/// how the peer goes on.
#[doc(hidden)]
pub fn timeout_after(
    current: Duration,
    deadline: Duration,
    set: impl FnOnce(Duration) -> std::io::Result<()>,
) -> Duration {
    if deadline == current {
        return current;
    }
    match set(deadline) {
        Ok(()) => deadline,
        Err(_) => current,
    }
}

fn incomplete(unit_name: &str, bytes: &[u8]) -> ! {
    fail(format!(
        "the connection ended before {unit_name} was complete: {:?}",
        String::from_utf8_lossy(bytes)
    ))
}

/// A client over the transport of `ntex::io::testing`: no port and no
/// kernel; a server drives the other half on the current runtime.
///
/// The server may write to it only as much as its allowance, which starts at
/// zero; a read of the peer sets it to [`READ_ALLOWANCE`] before each read of
/// the transport and sets it back to zero when it returns.
pub struct MemoryPeer {
    client: IoTest,
    /// Bytes read from the transport that neither [`MemoryPeer::next`] nor
    /// [`MemoryPeer::read_to_end`] has taken yet.
    unread: Vec<u8>,
}

/// The allowance, in bytes, that a read of a [`MemoryPeer`] sets for the server
/// before each read of the transport.
pub const READ_ALLOWANCE: usize = 64 * 1024;

impl MemoryPeer {
    /// Serves `app` with the HTTP/1 service of ntex, `HttpService::h1`, on
    /// the current runtime, over a new transport whose client half the peer
    /// holds.
    pub async fn serve<U, S>(app: U) -> Self
    where
        U: IntoServiceFactory<S, (), Request>,
        S: ServiceFactory<(), Request> + 'static,
        S::Error: ResponseError + 'static,
        S::InitError: IntoFailure,
        S::Res: Into<Response>,
    {
        let [peer] = Self::serve_each(app).await;
        peer
    }

    /// [`MemoryPeer::serve`] with `N` peers, each over a transport of its
    /// own, that one HTTP/1 service of `app` serves.
    pub async fn serve_each<const N: usize, U, S>(app: U) -> [Self; N]
    where
        U: IntoServiceFactory<S, (), Request>,
        S: ServiceFactory<(), Request> + 'static,
        S::Error: ResponseError + 'static,
        S::InitError: IntoFailure,
        S::Res: Into<Response>,
    {
        let connect = Self::connector(SharedCfg::default(), app);
        std::array::from_fn(|_| connect())
    }

    /// A maker of peers that one HTTP/1 service of `app` serves on the
    /// current runtime, each over a new transport whose server half carries
    /// `shared` as its configuration, from which the service reads its
    /// `HttpServiceConfig`.
    pub fn connector<U, S>(shared: SharedCfg, app: U) -> impl Fn() -> Self
    where
        U: IntoServiceFactory<S, (), Request>,
        S: ServiceFactory<(), Request> + 'static,
        S::Error: ResponseError + 'static,
        S::InitError: IntoFailure,
        S::Res: Into<Response>,
    {
        let service = std::rc::Rc::new(Pipeline::new((), HttpService::<_, Io, S::Error>::h1(app)));
        move || {
            let (client, server) = IoTest::create();
            let io = Io::new(server, shared.clone());
            let service = std::rc::Rc::clone(&service);
            ntex::rt::spawn(async move {
                let _ = service.call(io).await;
            });
            Self::over(client)
        }
    }

    /// A peer over `client`, the client half of a transport whose server
    /// half a stand drives itself.
    pub fn over(client: IoTest) -> Self {
        client.remote_buffer_cap(0);
        Self {
            client,
            unread: Vec::new(),
        }
    }

    /// Hands `bytes` to the server.
    pub fn send(&self, bytes: &[u8]) {
        self.client.write(bytes);
    }

    /// Ends the stream of the client: once the server took the bytes handed
    /// to it, its next read of the transport returns the end of the stream.
    /// The peer still reads what the server writes. It awaits
    /// `IoTest::close`, which also sleeps 35 ms on the runtime.
    pub async fn finish_writing(&self) {
        self.client.close().await;
    }

    /// Fails the read of the transport by the server that follows the bytes
    /// handed to it with `ConnectionReset`.
    pub fn reset(&self) {
        self.client
            .read_error(std::io::Error::from(ErrorKind::ConnectionReset));
    }

    /// The number of bytes handed to the server that the server has not
    /// taken from the transport yet.
    pub fn untaken(&self) -> usize {
        self.client.remote_buffer(|bytes| bytes.len())
    }

    /// Reads the response to `call`, which was sent, with [`framed`], as the
    /// named step `the response` of `super::runtime::within`. The bytes
    /// after it stay for the next read of the peer.
    ///
    /// # Panics
    ///
    /// Fails the leaf through `super::runtime::fail` when the server ends
    /// the connection before the response does.
    pub async fn response(&mut self, call: &Call) -> Framed {
        self.next("the response", |bytes| framed(bytes, call)).await
    }

    /// The bytes that the server writes while the runtime settles, as
    /// `super::runtime::settle` lets it, with the allowance of a read; they
    /// stay for the next read of the peer. When it returns, the allowance is
    /// zero.
    pub async fn written_while_settling(&mut self) -> Vec<u8> {
        self.client.remote_buffer_cap(READ_ALLOWANCE);
        settle().await;
        let bytes = self.client.read_any();
        self.client.remote_buffer_cap(0);
        self.unread.extend_from_slice(&bytes);
        bytes.to_vec()
    }

    /// Reads, as the named step `more of the response` of
    /// `super::runtime::within`, the bytes that the server writes next, at
    /// most [`READ_ALLOWANCE`] of them, sets the allowance to zero, lets the
    /// runtime settle, and returns their number, which is zero when the server
    /// ended the connection. The bytes stay for the next read of the peer.
    pub async fn more(&mut self) -> usize {
        self.client.remote_buffer_cap(READ_ALLOWANCE);
        let bytes = within("more of the response", self.client.read())
            .await
            .expect("the transport of ntex::io::testing reads without errors");
        self.client.remote_buffer_cap(0);
        self.unread.extend_from_slice(&bytes);
        settle().await;
        bytes.len()
    }

    /// Reads from the transport, as the named step `unit_name` of
    /// `super::runtime::within`, until `unit` reads a unit at the start of the
    /// bytes that no unit has taken yet, and returns that unit, as [`TcpPeer`]
    /// does. Before each read of the transport, it sets the allowance of the
    /// server to `READ_ALLOWANCE` bytes; when it returns, the allowance is
    /// zero.
    ///
    /// # Panics
    ///
    /// Fails the leaf through `super::runtime::fail` when the server ends
    /// the connection before the unit does.
    pub(super) async fn next<T>(
        &mut self,
        unit_name: &'static str,
        unit: impl Fn(&[u8]) -> Option<(T, usize)>,
    ) -> T {
        let value = within(unit_name, async {
            loop {
                if let Some((value, length)) = unit(&self.unread) {
                    self.unread.drain(..length);
                    return value;
                }
                self.client.remote_buffer_cap(READ_ALLOWANCE);
                let bytes = self
                    .client
                    .read()
                    .await
                    .expect("the transport of ntex::io::testing reads without errors");
                if bytes.is_empty() {
                    incomplete(unit_name, &self.unread);
                }
                self.unread.extend_from_slice(&bytes);
            }
        })
        .await;
        self.client.remote_buffer_cap(0);
        value
    }

    /// Reads, as the named step `the end of the connection` of
    /// `super::runtime::within`, until the server ends the connection, and
    /// returns what it carried after the units that the peer read before, as
    /// [`TcpPeer::read_to_end`] does. The transport of `ntex::io::testing` ends
    /// when the server closes or drops its half, and the client half takes
    /// every byte it is given, so the end is [`End::Eof`] and
    /// `write_stopped_at` is `None`. Before each read of the transport, it sets
    /// the allowance of the server to `READ_ALLOWANCE` bytes; when it returns,
    /// the allowance is zero. The bytes it returns do not stay for the next
    /// read of the peer.
    ///
    /// # Panics
    ///
    /// Fails the leaf through `super::runtime::fail` on bytes outside the
    /// area of [`ended`].
    pub async fn read_to_end(&mut self) -> Ended {
        within("the end of the connection", async {
            loop {
                self.client.remote_buffer_cap(READ_ALLOWANCE);
                let bytes = self
                    .client
                    .read()
                    .await
                    .expect("the transport of ntex::io::testing reads without errors");
                if bytes.is_empty() {
                    break;
                }
                self.unread.extend_from_slice(&bytes);
            }
        })
        .await;
        self.client.remote_buffer_cap(0);
        ended(&std::mem::take(&mut self.unread), None, End::Eof)
    }
}
