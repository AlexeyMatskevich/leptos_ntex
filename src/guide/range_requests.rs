//! `Range` with `If-Range` on a file: the reference for an operator.
//!
//! A request that this crate answers with `206` or `416` for its `Range` when
//! it has no `If-Range` field gets the whole file with `200` instead when it has
//! an `If-Range` that does not select the range and the base status of its
//! response is `200`; the section "Status" of the documentation of
//! [`ResponseOptions`] says what sets that status. An `If-Range` selects the
//! range only when its first line is the `ETag` that the adapter writes for the
//! file, as a strong tag, or an HTTP-date of the same second as the
//! `Last-Modified` that the adapter writes for the file. That `Last-Modified`
//! is the time of modification of the file whose bytes the response sends, cut
//! to the second. A client that resumes a download by the date can therefore
//! get a `206` with a part of the new content of the file when the file changed
//! while its time of modification stayed in that second, such as after two
//! writes within one second or after a deployment that gives a new file the
//! time of modification of the old one. The `ETag` that the adapter writes for
//! a file does not depend on that second alone.
//!
//! [`ResponseOptions`]: crate::ResponseOptions
