//! The metadata record of a stored page: the bytes that its publisher
//! stages and that a read of the page takes from its file.

use super::{RecordTag, StaticStorageError, Unread};
use crate::response::ResponseParts;
use ntex::http::{StatusCode, header};
use std::io::{self, Read};

/// The version of the records that the publisher writes.
const VERSION: u8 = 1;

/// The JSON of a record: the version, the digest of the HTML, the status
/// and the header fields, each with the bytes of its value.
type StoredResponse = (u8, String, Option<u16>, Vec<(String, Vec<u8>)>);

/// What a metadata record says of its page.
pub(super) struct Recorded {
    /// The digest of the HTML of the page.
    pub(super) digest: String,
    /// The status and the header fields of the page.
    pub(super) parts: ResponseParts,
}

/// The most bytes that a [`MetadataRecord`] holds: 1 MiB.
pub(super) const MAX_METADATA_BYTES: u64 = 1 << 20;

/// The bytes of the metadata record of a stored page, at most
/// [`MAX_METADATA_BYTES`] of them: [`MetadataRecord::encode`] makes the
/// record that the publisher stages, [`MetadataRecord::read`] the record
/// that a read of the page takes from its file, and
/// [`MetadataRecord::decode`] gives what a record says of its page.
pub(super) struct MetadataRecord {
    bytes: Vec<u8>,
}

impl MetadataRecord {
    /// The record of the version `1` of a page whose HTML has the digest
    /// `digest` and that is sent with `parts`; when its JSON is longer than
    /// [`MAX_METADATA_BYTES`] bytes,
    /// [`StaticStorageError::MetadataTooLarge`] with that limit and the
    /// length of the JSON.
    pub(super) fn encode(digest: &str, parts: &ResponseParts) -> Result<Self, StaticStorageError> {
        let headers = parts
            .headers
            .iter()
            .map(|(name, value)| (name.as_str().to_owned(), value.as_bytes().to_vec()))
            .collect();
        let status = parts.status.map(|status| status.as_u16());
        let response: StoredResponse = (VERSION, digest.to_owned(), status, headers);
        let bytes = serde_json::to_vec(&response).map_err(io::Error::other)?;
        let required = bytes.len() as u64;
        if required > MAX_METADATA_BYTES {
            return Err(StaticStorageError::MetadataTooLarge {
                limit: MAX_METADATA_BYTES,
                required,
            });
        }
        Ok(Self { bytes })
    }

    /// The record that `file` holds, read through at most one byte more than
    /// [`MAX_METADATA_BYTES`]: an error of the read is [`Unread::Failed`],
    /// and more than [`MAX_METADATA_BYTES`] bytes are [`Unread::Damaged`].
    pub(super) fn read(file: impl Read) -> Result<Self, Unread> {
        let mut bytes = Vec::new();
        file.take(MAX_METADATA_BYTES + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_METADATA_BYTES {
            return Err(Unread::Damaged(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("the metadata record is longer than {MAX_METADATA_BYTES} bytes"),
            )));
        }
        Ok(Self { bytes })
    }

    /// The digest, the status and the header fields that the record holds,
    /// each name with its values in the order of the record;
    /// [`Unread::Damaged`] when the record is not the JSON of a record of
    /// the version `1`, or its status or one of its header fields is not
    /// one that a response can carry.
    pub(super) fn decode(&self) -> Result<Recorded, Unread> {
        let (version, digest, status, headers): StoredResponse =
            serde_json::from_slice(&self.bytes).map_err(|error| Unread::Damaged(error.into()))?;
        if version != VERSION {
            return Err(Unread::inconsistent());
        }
        let mut parts = ResponseParts {
            status: status
                .map(StatusCode::from_u16)
                .transpose()
                .map_err(damaged)?,
            ..Default::default()
        };
        for (name, value) in headers {
            parts.headers.append(
                header::HeaderName::from_bytes(name.as_bytes()).map_err(damaged)?,
                header::HeaderValue::from_bytes(&value).map_err(damaged)?,
            );
        }
        Ok(Recorded { digest, parts })
    }

    /// The bytes of the record.
    pub(super) fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// The number of bytes of the record.
    pub(super) fn length(&self) -> u64 {
        self.bytes.len() as u64
    }

    /// The [`RecordTag`] of the bytes of the record.
    pub(super) fn tag(&self) -> RecordTag {
        RecordTag::of(&self.bytes)
    }
}

/// [`Unread::Damaged`] with `error`.
fn damaged(error: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> Unread {
    Unread::Damaged(io::Error::other(error))
}
