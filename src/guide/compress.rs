//! Responses under the `Compress` middleware of ntex: the reference for an
//! operator.
//!
//! The section "Recommended ntex wiring" of [the crate documentation](crate)
//! says in which order ntex passes a response through the middleware of an
//! `App`.
//!
//! The `Compress` middleware of ntex 4.13 does not encode a response that has a
//! `Content-Encoding` field or the status `101` or `204`, or whose body is absent,
//! empty or of a known length below 1 KiB (`Encoder::response`). It therefore does
//! not encode a response that a handler of this crate sends without content: a
//! `204`, a `205`, a `304`, or a refusal of the adapter without a body. It adds
//! `Accept-Encoding` to `Vary` of each response whose coding it negotiates, and
//! to a response that it encodes it adds `Content-Encoding` and leaves the
//! `ETag` and the `Last-Modified` fields as they are. A response of this crate
//! that serves a file and that `Compress` encodes therefore keeps its `ETag`
//! while its bytes become the encoded ones. The `ETag` of a response of this
//! crate that serves a file, when the response carries one, is the strong `ETag`
//! that the adapter writes for the file; the section "Header fields" of the
//! documentation of [`ResponseOptions`] says which fields set by the application
//! join such a response. For a file whose response carries an `ETag`, the
//! encoded and the identity representation therefore carry one strong `ETag`.
//! A response that sends the bytes of a precompressed `.br` or `.gz` sibling
//! carries its `Content-Encoding` field, so `Compress` leaves it as it is.
//! The `206` with which this crate sends the part of a file that the `Range` of
//! a request selects comes from `NamedFile` of ntex-files 4.8, which marks it as
//! not to be encoded (`ContentEncoding::Identity`), so `Compress` leaves it as it
//! is, whatever the length of the part.
//! The adapter evaluates the conditional and range fields of a request for a
//! file without knowing whether `Compress` encoded the response from which the
//! client took the `ETag` or the `Last-Modified`. Where the conditions of a
//! request name an `ETag` or a `Last-Modified` that the client took from a
//! response that `Compress` encoded, such as an `If-Range` or an `If-Match` with
//! that `ETag`, a `206` with which this crate answers the `Range` of that request
//! sends a part of a file as it is stored, and not a part of the encoded bytes
//! that the client received. The adapter can likewise answer with `304` a request
//! whose `If-None-Match` names that `ETag` and that does not accept the coding of
//! that response. For a file that the serving helpers serve and that clients are
//! to resume in an encoded form, store a `.br` or `.gz` sibling of it: the
//! rustdoc of [`site_pkg_dir_service`] says when the serving helpers look for one,
//! and the above holds for a request to which they send the file itself.
//!
//! [`ResponseOptions`]: crate::ResponseOptions
//! [`site_pkg_dir_service`]: crate::site_pkg_dir_service
