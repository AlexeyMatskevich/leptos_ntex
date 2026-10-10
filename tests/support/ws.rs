//! WebSocket over the peers of `super::wire`: the call of a handshake,
//! [`handshake`], the bytes of a client frame, [`client_frame`], and the
//! frames that a server writes, which `frames` of [`TcpPeer`] and
//! [`MemoryPeer`] read with [`frame`].
//!
//! `super::wire::request` writes the handshake, and `response` of the peer
//! reads the answer to it; the bytes after the head of a `101` answer stay
//! with the peer for `frames`. On a real connection, the end of an exchange
//! is the `super::wire::End` that `TcpPeer::read_to_end` returns after the
//! last frame of the exchange is read, since it reads no frames itself.

use ntex::{
    util::BytesMut,
    ws::{OpCode, Parser},
};

use super::{
    http::Call,
    runtime::fail,
    wire::{MemoryPeer, TcpPeer},
};

/// The key of [`handshake`]: the sample nonce of RFC 6455, section 1.3.
pub const KEY: &str = "dGhlIHNhbXBsZSBub25jZQ==";

/// `GET target` with the header lines of a handshake of WebSocket version
/// 13 with [`KEY`]. A leaf that varies a line of a handshake edits the
/// `headers` of the call.
pub fn handshake(target: &str) -> Call {
    Call::get(target)
        .header("host", "example.test")
        .header("upgrade", "websocket")
        .header("connection", "upgrade")
        .header("sec-websocket-version", "13")
        .header("sec-websocket-key", KEY)
}

/// The masking key of [`client_frame`]: the key of the examples of
/// RFC 6455, section 5.7.
const MASK: [u8; 4] = [0x37, 0xfa, 0x21, 0x3d];

/// The bytes of a client frame: `first` as its first byte, which holds the
/// FIN bit, the RSV bits and the opcode as given, the payload length in its
/// shortest form with the mask bit set, [`MASK`], and `payload` masked with
/// it (RFC 6455, section 5.2).
pub fn client_frame(first: u8, payload: &[u8]) -> Vec<u8> {
    let mut bytes = vec![first];
    match payload.len() {
        length @ 0..=125 => bytes.push(0x80 | length as u8),
        length @ 126..=0xffff => {
            bytes.push(0x80 | 126);
            bytes.extend_from_slice(&(length as u16).to_be_bytes());
        }
        length => {
            bytes.push(0x80 | 127);
            bytes.extend_from_slice(&(length as u64).to_be_bytes());
        }
    }
    bytes.extend_from_slice(&MASK);
    bytes.extend(
        payload
            .iter()
            .zip(MASK.iter().cycle())
            .map(|(byte, key)| byte ^ key),
    );
    bytes
}

/// A frame that a server wrote, as [`frame`] reads it.
#[derive(Debug, PartialEq, Eq)]
pub struct Frame {
    pub fin: bool,
    pub opcode: OpCode,
    pub payload: Vec<u8>,
}

/// Reads the frame that a server wrote at the start of `bytes`: `Some` of
/// the frame and the number of bytes it takes, or `None` when `bytes` ends
/// before the frame does.
///
/// The area of this reader: a frame that `ntex::ws::Parser` reads as a
/// client reads it, that is unmasked, with an opcode that RFC 6455 defines
/// and, for a Ping or a Pong, a payload of at most 125 bytes, other than a
/// Close that the parser returns without a payload after a header longer
/// than two bytes: it returns a Close with a payload of more than 125 bytes
/// so, without taking the payload. The frame holds the FIN bit, the opcode
/// and the payload; the RSV bits and the form of the payload length are not
/// read.
///
/// # Panics
///
/// Fails the leaf through `super::runtime::fail` on bytes outside that
/// area.
fn frame(bytes: &[u8]) -> Option<(Frame, usize)> {
    let mut buffer = BytesMut::copy_from_slice(bytes);
    let (fin, opcode, payload) = match Parser::parse(&mut buffer, false, usize::MAX) {
        Ok(Some(frame)) => frame,
        Ok(None) => return None,
        Err(error) => outside(&error.to_string(), bytes),
    };
    let length = bytes.len() - buffer.len();
    if opcode == OpCode::Close && payload.is_none() && length > 2 {
        outside(
            "a Close without a payload after a header longer than two bytes",
            bytes,
        );
    }
    let frame = Frame {
        fin,
        opcode,
        payload: payload.map(|payload| payload.to_vec()).unwrap_or_default(),
    };
    Some((frame, length))
}

fn outside(what: &str, bytes: &[u8]) -> ! {
    fail(format!(
        "the WebSocket stand reads frames that ntex::ws::Parser reads as a client and takes whole; revisit it for {what}: {bytes:?}"
    ))
}

impl TcpPeer {
    /// Reads the next `count` frames that the server wrote, with [`frame`],
    /// as the named step `the frame`.
    ///
    /// # Panics
    ///
    /// Fails the leaf through `super::runtime::fail` when the connection
    /// ends before the last of them does.
    pub fn frames(&mut self, count: usize) -> Vec<Frame> {
        (0..count).map(|_| self.next("the frame", frame)).collect()
    }
}

impl MemoryPeer {
    /// Reads the next `count` frames that the server wrote, with [`frame`],
    /// as the named step `the frame` of `super::runtime::within`.
    ///
    /// # Panics
    ///
    /// Fails the leaf through `super::runtime::fail` when the server ends
    /// the connection before the last of them does.
    pub async fn frames(&mut self, count: usize) -> Vec<Frame> {
        let mut frames = Vec::with_capacity(count);
        for _ in 0..count {
            frames.push(self.next("the frame", frame).await);
        }
        frames
    }
}
