//! The representation of a stored file and the answer to a request for it.
//!
//! [`decide`] evaluates the conditional and range header fields of a request
//! against the length and the [`Validators`] of a [`Representation`];
//! [`respond`] gives the answer of each [`Decision`].
//! `ntex_files::NamedFile` streams the bytes of a file behind [`body`].

use std::fs;
use std::path::Path;
use std::str::FromStr;
use std::time::{SystemTime, UNIX_EPOCH};

use ntex::http::{
    Method, StatusCode,
    header::{self, HeaderValue},
};
use ntex::web::{HttpRequest, HttpResponse};
use ntex_files::header::{
    EntityTag, Header, HttpDate, IfMatch, IfModifiedSince, IfNoneMatch, IfUnmodifiedSince, Raw,
};

use crate::files::{Coding, FileRefusal};
use crate::fs_boundary::Opened;

/// The first second of the year 10000, after the last time of modification
/// that an HTTP-date can carry.
const DATES_END: u64 = 253_402_300_800;

/// The validators of a representation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Validators {
    etag: Option<EntityTag>,
    last_modified: Option<HttpDate>,
}

impl Validators {
    /// The validators of the file that `metadata` describes:
    /// [`Validators::at`] its [`inode`](crate::platform::inode), its length
    /// and its time of modification, when that is readable.
    pub(crate) fn of(metadata: &fs::Metadata) -> Self {
        Self::at(
            crate::platform::inode(metadata),
            metadata.len(),
            metadata.modified().ok(),
        )
    }

    /// The validators of a file with `inode` and `len` bytes, last modified
    /// at `modified`. When [`dated`] gives `modified` a time, the strong
    /// `ETag` is `"{inode:x}:{len:x}:{seconds:x}:{nanoseconds:x}"`, with the
    /// seconds and nanoseconds of that time since the Unix epoch, and
    /// `Last-Modified` is that time. Otherwise there are neither.
    ///
    /// That `ETag` is the one that `NamedFile` of ntex-files 4.8.5 writes,
    /// with its own validators, for a file to which [`dated`] gives a time.
    /// For a file last modified in the year 10000 or later, that `NamedFile`
    /// writes an `ETag` and no `Last-Modified`, and this function gives
    /// neither.
    fn at(inode: u64, len: u64, modified: Option<SystemTime>) -> Self {
        match dated(modified) {
            Some((modified, since)) => Self {
                etag: Some(EntityTag::strong(format!(
                    "{inode:x}:{len:x}:{:x}:{:x}",
                    since.as_secs(),
                    since.subsec_nanos()
                ))),
                last_modified: Some(HttpDate::from(modified)),
            },
            None => Self {
                etag: None,
                last_modified: None,
            },
        }
    }

    /// The validators of a stored page whose metadata record has `tag`,
    /// with the HTML file that `metadata` describes:
    /// [`Validators::of_record_at`] its time of modification, when that is
    /// readable.
    pub(crate) fn of_record(tag: &RecordTag, metadata: &fs::Metadata) -> Self {
        Self::of_record_at(tag, metadata.modified().ok())
    }

    /// The validators of a stored page whose metadata record has `tag`, with
    /// an HTML file last modified at `modified`: the strong `ETag` `tag`,
    /// and, when [`dated`] gives `modified` a time, `Last-Modified` that
    /// time.
    fn of_record_at(tag: &RecordTag, modified: Option<SystemTime>) -> Self {
        Self {
            etag: Some(EntityTag::strong(tag.0.clone())),
            last_modified: dated(modified).map(|(modified, _)| HttpDate::from(modified)),
        }
    }
}

/// `modified` with its time since the Unix epoch, when `modified` is set
/// and falls in the years 1970 to 9999. An HTTP-date carries no other time,
/// and [`Validators::at`] makes both validators of a file from this one time.
fn dated(modified: Option<SystemTime>) -> Option<(SystemTime, std::time::Duration)> {
    let modified = modified?;
    let since = modified.duration_since(UNIX_EPOCH).ok()?;
    (since.as_secs() < DATES_END).then_some((modified, since))
}

/// The tag of the metadata record of a stored page: the first 32
/// hexadecimal digits, in lowercase, of the SHA-256 digest of the bytes of
/// the record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RecordTag(String);

impl RecordTag {
    /// The tag of the metadata record whose bytes are `record`.
    pub(crate) fn of(record: &[u8]) -> Self {
        use sha2::Digest;
        let digest = format!("{:x}", sha2::Sha256::digest(record));
        Self(digest[..32].to_owned())
    }
}

/// A file opened for a response, with the length that one status of the
/// file gives and the [`Validators`] of the representation.
pub(crate) struct Representation {
    named: ntex_files::NamedFile,
    len: u64,
    media_type: mime::Mime,
    validators: Validators,
    coding: Coding,
}

impl Representation {
    /// The representation of the file of `opened`, opened for the path
    /// `name` and chosen among the files stored for that path as `coding`
    /// says: the length and the [`Validators::of`] the status of `opened`,
    /// the media type that `ntex_files::file_extension_to_mime` gives the
    /// extension of `name`, or `application/octet-stream` when `name` has no
    /// extension in Unicode, and the file handed to
    /// `ntex_files::NamedFile::from_file` with `name`, which reads its own
    /// status of the file then. The error is the one of that function.
    pub(crate) fn of_file(opened: Opened, name: &Path, coding: Coding) -> std::io::Result<Self> {
        let Opened { file, metadata } = opened;
        let named = ntex_files::NamedFile::from_file(file, name)?;
        let media_type = name
            .extension()
            .and_then(|extension| extension.to_str())
            .map_or(
                mime::APPLICATION_OCTET_STREAM,
                ntex_files::file_extension_to_mime,
            );
        Ok(Self {
            named,
            len: metadata.len(),
            media_type,
            validators: Validators::of(&metadata),
            coding,
        })
    }

    /// The representation of the stored page of `opened`, opened for the
    /// path `name`: [`Representation::of_file`] of it, not negotiated, with
    /// the [`Validators::of_record`] `tag` and the status of `opened` when
    /// `tag` is set, the tag of the metadata record of the page. The error
    /// is the one of `Representation::of_file`.
    pub(crate) fn of_page(
        opened: Opened,
        name: &Path,
        tag: Option<&RecordTag>,
    ) -> std::io::Result<Self> {
        let validators = tag.map(|tag| Validators::of_record(tag, &opened.metadata));
        let representation = Self::of_file(opened, name, Coding::NotNegotiated)?;
        Ok(match validators {
            Some(validators) => Self {
                validators,
                ..representation
            },
            None => representation,
        })
    }

    /// This representation with `media_type`.
    pub(crate) fn with_media_type(self, media_type: mime::Mime) -> Self {
        Self { media_type, ..self }
    }

    /// How the file was chosen among the files stored for its path.
    pub(crate) fn coding(&self) -> Coding {
        self.coding
    }

    /// The length of the file, in bytes, from the status of the [`Opened`]
    /// of [`Representation::of_file`].
    pub(crate) fn len(&self) -> u64 {
        self.len
    }

    /// The validators of this representation.
    pub(crate) fn validators(&self) -> &Validators {
        &self.validators
    }
}

/// The file of a representation, which the specs of the crate read.
#[cfg(test)]
impl std::ops::Deref for Representation {
    type Target = fs::File;

    fn deref(&self) -> &fs::File {
        self.named.file()
    }
}

#[cfg(test)]
impl std::ops::DerefMut for Representation {
    fn deref_mut(&mut self) -> &mut fs::File {
        &mut self.named
    }
}

#[cfg(test)]
impl Representation {
    /// The file of this representation.
    pub(crate) fn file(&self) -> &fs::File {
        self.named.file()
    }
}

/// The method of a request, as [`decide`] reads it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Requested {
    Get,
    Head,
    Other,
}

/// A conditional header field of a request.
#[derive(Clone, Debug, PartialEq)]
enum Field<T> {
    /// The request does not have the field.
    Absent,
    /// The request has the field, and [`Conditions::of`] reads no value
    /// from it.
    Unread,
    /// The value that [`Conditions::of`] reads from the field.
    Read(T),
}

/// One range of `Range: bytes=…`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Spec {
    /// `first-last`, or `first-` when `last` is `None`.
    From { first: u64, last: Option<u64> },
    /// `-length`: the last `length` bytes.
    Suffix(u64),
}

/// The first line of the `Range` field of a request.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Ranges {
    /// The request does not have the field.
    Absent,
    /// The unit of the line is not `bytes` by the rules of [`ranges`].
    OtherUnit,
    /// The line is malformed by the rules of [`ranges`].
    Malformed,
    /// The ranges of the line, in their order.
    Bytes(Vec<Spec>),
}

/// The value of the first line of the `If-Range` field of a request.
#[derive(Clone, Debug, PartialEq)]
enum IfRange {
    Tag(EntityTag),
    Date(HttpDate),
    Malformed,
}

/// The conditional and range header fields of a request and its method,
/// read once.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Conditions {
    method: Requested,
    if_match: Field<IfMatch>,
    if_unmodified_since: Field<HttpDate>,
    if_none_match: Field<IfNoneMatch>,
    if_modified_since: Field<HttpDate>,
    range: Ranges,
    if_range: Option<IfRange>,
}

impl Conditions {
    /// The conditions of `request`:
    ///
    /// - `If-Match` and `If-None-Match`: each line of the field, read by
    ///   the `Header` implementation of ntex-files as one field;
    ///   [`Field::Unread`] when it gives an error;
    /// - `If-Unmodified-Since` and `If-Modified-Since`: the HTTP-date of the
    ///   field, read by ntex-files, when the field has one line;
    ///   [`Field::Unread`] when it has more than one, or when that reader
    ///   gives an error;
    /// - `Range`: its first line, read by [`ranges`];
    /// - `If-Range`: its first line, read by [`if_range`].
    pub(crate) fn of(request: &HttpRequest) -> Self {
        let method = match *request.method() {
            Method::GET => Requested::Get,
            Method::HEAD => Requested::Head,
            _ => Requested::Other,
        };
        let headers = request.headers();
        let raw = |name: &header::HeaderName| -> Option<Raw> {
            let lines: Vec<Vec<u8>> = headers
                .get_all(name)
                .map(|value| value.as_bytes().to_vec())
                .collect();
            (!lines.is_empty()).then(|| Raw::from(lines))
        };
        fn read<T: Header, V>(raw: Option<Raw>, value: impl FnOnce(T) -> V) -> Field<V> {
            match raw {
                None => Field::Absent,
                Some(raw) => {
                    T::parse_header(&raw).map_or(Field::Unread, |parsed| Field::Read(value(parsed)))
                }
            }
        }
        Self {
            method,
            if_match: read::<IfMatch, _>(raw(&header::IF_MATCH), |field| field),
            if_unmodified_since: read::<IfUnmodifiedSince, _>(
                raw(&header::IF_UNMODIFIED_SINCE),
                |IfUnmodifiedSince(date)| date,
            ),
            if_none_match: read::<IfNoneMatch, _>(raw(&header::IF_NONE_MATCH), |field| field),
            if_modified_since: read::<IfModifiedSince, _>(
                raw(&header::IF_MODIFIED_SINCE),
                |IfModifiedSince(date)| date,
            ),
            range: headers.get(header::RANGE).map_or(Ranges::Absent, ranges),
            if_range: headers.get(header::IF_RANGE).map(if_range),
        }
    }

    /// Whether the request has `Range`, `If-Match`, `If-None-Match`,
    /// `If-Modified-Since` or `If-Unmodified-Since`.
    fn has_a_field_of_a_redirection(&self) -> bool {
        self.range != Ranges::Absent
            || self.if_match != Field::Absent
            || self.if_none_match != Field::Absent
            || self.if_modified_since != Field::Absent
            || self.if_unmodified_since != Field::Absent
    }
}

/// The ranges of `value`, a line of `Range`:
///
/// - [`Ranges::Malformed`] when [`field::text`](crate::field::text) gives no
///   text of `value`, or its text has no `=`;
/// - [`Ranges::OtherUnit`] when the text before its first `=` is not `bytes`
///   in any case;
/// - [`Ranges::Bytes`] with its ranges, in their order, when the text after
///   that `=`, split at each `,`, with whitespace trimmed from each element
///   and the empty elements skipped, has an element, and each element is
///   `first-last` with `first` not above `last`, `first-`, or `-length`,
///   with optional whitespace around its `-`, where each number is one or
///   more ASCII digits, and a number past [`u64::MAX`] is read as
///   [`u64::MAX`];
/// - otherwise [`Ranges::Malformed`].
fn ranges(value: &HeaderValue) -> Ranges {
    let Some((unit, set)) = crate::field::text(value).and_then(|text| text.split_once('=')) else {
        return Ranges::Malformed;
    };
    if !unit.eq_ignore_ascii_case("bytes") {
        return Ranges::OtherUnit;
    }
    let number = |digits: &str| -> Option<u64> {
        (!digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit())).then(|| {
            digits.bytes().fold(0u64, |number, digit| {
                number
                    .saturating_mul(10)
                    .saturating_add(u64::from(digit - b'0'))
            })
        })
    };
    let mut specs = Vec::new();
    for element in set
        .split(',')
        .map(str::trim)
        .filter(|element| !element.is_empty())
    {
        let Some((first, last)) = element.split_once('-') else {
            return Ranges::Malformed;
        };
        let (first, last) = (first.trim(), last.trim());
        let spec = if first.is_empty() {
            number(last).map(Spec::Suffix)
        } else if last.is_empty() {
            number(first).map(|first| Spec::From { first, last: None })
        } else {
            number(first)
                .zip(number(last))
                .filter(|(first, last)| first <= last)
                .map(|(first, last)| Spec::From {
                    first,
                    last: Some(last),
                })
        };
        match spec {
            Some(spec) => specs.push(spec),
            None => return Ranges::Malformed,
        }
    }
    if specs.is_empty() {
        Ranges::Malformed
    } else {
        Ranges::Bytes(specs)
    }
}

/// The value of `value`, a line of `If-Range`: [`IfRange::Malformed`] when
/// [`field::text`](crate::field::text) gives no text of `value`; else an
/// entity-tag when ntex-files reads one from that text, else an
/// HTTP-date when it reads one, else [`IfRange::Malformed`].
fn if_range(value: &HeaderValue) -> IfRange {
    let Some(text) = crate::field::text(value) else {
        return IfRange::Malformed;
    };
    if let Ok(tag) = EntityTag::from_str(text) {
        IfRange::Tag(tag)
    } else if let Ok(date) = HttpDate::from_str(text) {
        IfRange::Date(date)
    } else {
        IfRange::Malformed
    }
}

/// What a response to a request for a [`Representation`] is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Decision {
    /// The representation, with the base status.
    Full,
    /// The base status, a redirection, without content.
    Bare,
    /// `304`: the copy of the client is current.
    NotModified,
    /// `412`: a precondition fails.
    PreconditionFailed,
    /// `206` with the bytes `start` to `end`, both included.
    Partial { start: u64, end: u64 },
    /// `416`.
    Unsatisfiable,
}

/// The decision for a request with `conditions` for a representation of
/// `len` bytes with `validators`, whose status before the evaluation is
/// `base`. Of these rules, the first that applies gives it:
///
/// 1. `base` is not a success (`2xx`): [`Decision::Bare`] when `base` is a
///    redirection (`3xx`) and the request has `Range`, `If-Match`,
///    `If-None-Match`, `If-Modified-Since` or `If-Unmodified-Since`;
///    otherwise [`Decision::Full`].
/// 2. `If-Match` is read, and it is neither `*` nor a list with a tag that
///    is the `ETag` of `validators` by the strong comparison:
///    [`Decision::PreconditionFailed`].
/// 3. The request has no `If-Match`, `If-Unmodified-Since` is read, and the
///    `Last-Modified` of `validators` is later than its date:
///    [`Decision::PreconditionFailed`].
/// 4. `If-None-Match` is read, and it is `*` or a list with a tag that is the
///    `ETag` of `validators` by the weak comparison: [`Decision::NotModified`]
///    to a `GET` or a `HEAD`, otherwise [`Decision::PreconditionFailed`].
/// 5. The request is a `GET` or a `HEAD` without `If-None-Match`,
///    `If-Modified-Since` is read, and the `Last-Modified` of `validators` is
///    not later than its date: [`Decision::NotModified`].
/// 6. The request is not a `GET`, `base` is not `200`, or the ranges of the
///    request are [`Ranges::Absent`] or [`Ranges::OtherUnit`]:
///    [`Decision::Full`].
/// 7. The request has `If-Range`, and it is not a strong tag that is the
///    `ETag` of `validators` and not the date of the `Last-Modified` of
///    `validators`: [`Decision::Full`].
/// 8. The ranges are [`Ranges::Malformed`]: [`Decision::Unsatisfiable`].
/// 9. The first satisfiable range, `first-last` or `first-` with `first`
///    below `len`, or `-length` with `length` above `0`: when `len` is `0`,
///    [`Decision::Full`]; otherwise [`Decision::Partial`] with its bytes,
///    up to the last byte of the representation.
/// 10. [`Decision::Unsatisfiable`].
///
/// Dates are compared to the second, the precision of an HTTP-date.
pub(crate) fn decide(
    conditions: &Conditions,
    base: StatusCode,
    len: u64,
    validators: &Validators,
) -> Decision {
    if !base.is_success() {
        return if base.is_redirection() && conditions.has_a_field_of_a_redirection() {
            Decision::Bare
        } else {
            Decision::Full
        };
    }
    let etag = validators.etag.as_ref();
    let modified = validators.last_modified.map(SystemTime::from);
    let later_than = |date: &HttpDate| modified.is_some_and(|m| m > SystemTime::from(*date));
    let get_or_head = matches!(conditions.method, Requested::Get | Requested::Head);
    if let Field::Read(IfMatch::Items(tags)) = &conditions.if_match
        && !tags
            .iter()
            .any(|tag| etag.is_some_and(|etag| tag.strong_eq(etag)))
    {
        return Decision::PreconditionFailed;
    }
    if conditions.if_match == Field::Absent
        && let Field::Read(date) = &conditions.if_unmodified_since
        && later_than(date)
    {
        return Decision::PreconditionFailed;
    }
    let none_match = match &conditions.if_none_match {
        Field::Read(IfNoneMatch::Any) => true,
        Field::Read(IfNoneMatch::Items(tags)) => tags
            .iter()
            .any(|tag| etag.is_some_and(|etag| tag.weak_eq(etag))),
        Field::Absent | Field::Unread => false,
    };
    if none_match {
        return if get_or_head {
            Decision::NotModified
        } else {
            Decision::PreconditionFailed
        };
    }
    if get_or_head
        && conditions.if_none_match == Field::Absent
        && let Field::Read(date) = &conditions.if_modified_since
        && modified.is_some()
        && !later_than(date)
    {
        return Decision::NotModified;
    }
    let specs = match &conditions.range {
        _ if conditions.method != Requested::Get || base != StatusCode::OK => {
            return Decision::Full;
        }
        Ranges::Absent | Ranges::OtherUnit => return Decision::Full,
        Ranges::Malformed => None,
        Ranges::Bytes(specs) => Some(specs),
    };
    let selects = |condition: &IfRange| match condition {
        IfRange::Tag(tag) => etag.is_some_and(|etag| tag.strong_eq(etag)),
        IfRange::Date(date) => validators.last_modified == Some(*date),
        IfRange::Malformed => false,
    };
    if conditions
        .if_range
        .as_ref()
        .is_some_and(|condition| !selects(condition))
    {
        return Decision::Full;
    }
    let Some(specs) = specs else {
        return Decision::Unsatisfiable;
    };
    let satisfiable = specs.iter().find_map(|spec| match *spec {
        Spec::From { first, last } if first < len => {
            Some((first, last.map_or(len - 1, |last| last.min(len - 1))))
        }
        Spec::Suffix(length) if length > 0 => Some((len - length.min(len), len.wrapping_sub(1))),
        Spec::From { .. } | Spec::Suffix(_) => None,
    });
    match satisfiable {
        Some(_) if len == 0 => Decision::Full,
        Some((start, end)) => Decision::Partial { start, end },
        None => Decision::Unsatisfiable,
    }
}

/// The answer of `decision` for `representation`, with `base` as the status
/// of its representation, to `request`:
///
/// - for [`Decision::Full`], the [`body`] of the file, with the status
///   `base`;
/// - for [`Decision::Partial`], the [`body`] of its bytes, with `206`;
/// - for [`Decision::NotModified`], `304` without content, with
///   `Content-Type` and `Accept-Ranges: bytes`;
/// - for [`Decision::Bare`], `base` without content;
/// - for [`Decision::PreconditionFailed`],
///   [`FileRefusal::PreconditionFailed`];
/// - for [`Decision::Unsatisfiable`], [`FileRefusal::RangeNotSatisfiable`]
///   with the length of `representation`.
///
/// The `ETag` and the `Last-Modified` of the validators of `representation`
/// that it has are sent with the answers of `Full`, `Partial` and
/// `NotModified`, and the `Content-Encoding` of a precompressed file with
/// the answers of `Partial` and of `Full` when [`forbids_content`] does not
/// hold for `base`.
///
/// [`forbids_content`]: crate::entry::forbids_content
pub(crate) fn respond(
    representation: Representation,
    decision: Decision,
    base: StatusCode,
    request: &HttpRequest,
) -> Result<HttpResponse, FileRefusal> {
    let validators = representation.validators.clone();
    let coding = representation.coding;
    let (mut response, encoded) = match decision {
        Decision::Full => {
            let mut response = body(representation, None, request)?;
            *response.status_mut() = base;
            (response, !crate::entry::forbids_content(base))
        }
        Decision::Partial { start, end } => {
            (body(representation, Some((start, end)), request)?, true)
        }
        Decision::NotModified => {
            let response = HttpResponse::builder(StatusCode::NOT_MODIFIED)
                .header(header::CONTENT_TYPE, representation.media_type.to_string())
                .header(header::ACCEPT_RANGES, "bytes")
                .build();
            (response, false)
        }
        Decision::Bare => return Ok(HttpResponse::builder(base).build()),
        Decision::PreconditionFailed => return Err(FileRefusal::PreconditionFailed),
        Decision::Unsatisfiable => {
            return Err(FileRefusal::RangeNotSatisfiable {
                size: representation.len,
            });
        }
    };
    let headers = response.headers_mut();
    if let Some(modified) = validators.last_modified
        && let Ok(value) = HeaderValue::from_str(&modified.to_string())
    {
        headers.insert(header::LAST_MODIFIED, value);
    }
    if let Some(etag) = &validators.etag
        && let Ok(value) = HeaderValue::from_str(&etag.to_string())
    {
        headers.insert(header::ETAG, value);
    }
    if let (Coding::Precompressed(variant), true) = (coding, encoded) {
        headers.insert(
            header::CONTENT_ENCODING,
            HeaderValue::from_static(variant.header_value()),
        );
    }
    Ok(response)
}

/// The response of the `ntex_files::NamedFile` of `representation`, handed
/// the media type of `representation`, for a precompressed file the
/// `ContentEncoding` of its coding, its validators turned off, and a
/// threshold of zero below which it would read the file on the thread of the
/// request instead of in the blocking thread pool. With
/// `range`, the bytes `start` to `end` are asked of it in a request that
/// carries only `Range: bytes=start-end`; without `range`, it is handed
/// `request` when that has none of `If-Match`, `If-None-Match`,
/// `If-Modified-Since`, `If-Unmodified-Since` and `Range`, and else a
/// request without header fields.
///
/// The adapter evaluates the request in [`decide`] and sets the validators
/// of the response in [`respond`]; `NamedFile` is asked only for the bytes
/// that the decision selected. With its validators off, `NamedFile` of
/// ntex-files 4.8.5 still evaluates a request: to a `GET` of a file of six
/// bytes, it answers `If-Match: "x"` with `412`, `If-None-Match: *` with
/// `304` and `Range: bytes=3-4` with `206`, so a request with one of these
/// fields is not handed to it. `If-Range` changes its answer only together
/// with `Range`, and it takes a range only from a request.
///
/// The error is [`FileRefusal::Unreadable`] when [`streams`] does not hold
/// for that answer.
#[allow(
    clippy::disallowed_types,
    reason = "NamedFile reads the range that it streams from a request"
)]
fn body(
    representation: Representation,
    range: Option<(u64, u64)>,
    request: &HttpRequest,
) -> Result<HttpResponse, FileRefusal> {
    let Representation {
        named,
        media_type,
        coding,
        ..
    } = representation;
    let mut file = named
        .use_etag(false)
        .use_last_modified(false)
        .read_mode_threshold(0)
        .set_content_type(media_type);
    if let Coding::Precompressed(variant) = coding {
        file = file.set_content_encoding(variant.content_encoding());
    }
    let read = [
        header::IF_MATCH,
        header::IF_NONE_MATCH,
        header::IF_MODIFIED_SINCE,
        header::IF_UNMODIFIED_SINCE,
        header::RANGE,
    ];
    let response = match range {
        None if read
            .iter()
            .all(|name| !request.headers().contains_key(name)) =>
        {
            file.into_response(request)
        }
        None => file.into_response(&ntex::web::test::TestRequest::default().to_http_request()),
        Some((start, end)) => file.into_response(
            &ntex::web::test::TestRequest::default()
                .header(header::RANGE, format!("bytes={start}-{end}"))
                .to_http_request(),
        ),
    };
    if streams(response.status(), range.is_some()) {
        Ok(response)
    } else {
        Err(FileRefusal::Unreadable)
    }
}

/// Whether an answer of `ntex_files::NamedFile` with `status`, to a request
/// that asks it for a range when `ranged` holds, streams the bytes of the
/// file: `200` to a request without a range, `206` to a request for a range.
/// To the request for the bytes `start` to `end`, `start` not above `end`,
/// that [`body`] builds, `NamedFile` of ntex-files 4.8.5 answers `206` when
/// `start` is below the length that it read from the file, and `416`
/// otherwise.
fn streams(status: StatusCode, ranged: bool) -> bool {
    let streamed = if ranged {
        StatusCode::PARTIAL_CONTENT
    } else {
        StatusCode::OK
    };
    status == streamed
}

#[cfg(test)]
#[path = "representation_specs.rs"]
mod specs;
