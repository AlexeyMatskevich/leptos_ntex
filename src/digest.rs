//! The text of the SHA-256 digests that the adapter writes to disk and into
//! header fields.

use sha2::{Digest, Sha256};

/// The digest of `bytes`: 64 hexadecimal digits in lowercase.
pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    finished(Sha256::new_with_prefix(bytes))
}

/// The digest of the bytes that `hasher` took, written as [`sha256_hex`]
/// writes it.
pub(crate) fn finished(hasher: Sha256) -> String {
    hex::encode(hasher.finalize())
}
