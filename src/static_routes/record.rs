//! The metadata record of a stored page: the bytes that its publisher
//! stages and that a read of the page takes from its file.

use super::{RecordTag, StaticStorageError, StoredResponse, Unread};
use std::io::{self, Read};

/// The most bytes that a [`MetadataRecord`] holds: 1 MiB.
pub(super) const MAX_METADATA_BYTES: u64 = 1 << 20;

/// The bytes of the metadata record of a stored page, at most
/// [`MAX_METADATA_BYTES`] of them: [`MetadataRecord::encode`] makes the
/// record that the publisher stages, and [`MetadataRecord::read`] the record
/// that a read of the page takes from its file.
pub(super) struct MetadataRecord {
    bytes: Vec<u8>,
}

impl MetadataRecord {
    /// The record whose bytes are the JSON of `response`; when the JSON is
    /// longer than [`MAX_METADATA_BYTES`] bytes,
    /// [`StaticStorageError::MetadataTooLarge`] with that limit and the
    /// length of the JSON.
    pub(super) fn encode(response: &StoredResponse) -> Result<Self, StaticStorageError> {
        let bytes = serde_json::to_vec(response).map_err(io::Error::other)?;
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

    /// The [`StoredResponse`] that the record holds; a record that does not
    /// parse as one is [`Unread::Damaged`].
    pub(super) fn decode(&self) -> Result<StoredResponse, Unread> {
        serde_json::from_slice(&self.bytes).map_err(|error| Unread::Damaged(error.into()))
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
