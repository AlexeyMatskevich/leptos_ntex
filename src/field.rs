//! The text of the value of a header field, as the adapter reads it.

use ntex::http::header::HeaderValue;

/// The text of `value`, the value of a header field: its bytes as a `str`
/// when each of them is ASCII, otherwise `None`.
pub(crate) fn text(value: &HeaderValue) -> Option<&str> {
    std::str::from_utf8(value.as_bytes())
        .ok()
        .filter(|text| text.is_ascii())
}

#[cfg(test)]
#[path = "field_specs.rs"]
mod specs;
