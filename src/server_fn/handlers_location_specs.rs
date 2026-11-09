//! The references that [`same_origin_location`] emits for a `Location`
//! value, checked against the `url` crate, a parser of the WHATWG URL
//! Standard, and against the reference that the value names (`read`).
//!
//! The space: each byte that a `HeaderValue` holds, as `from_bytes` accepts
//! it, at the first and the second position of a path with each tail of
//! `TAILS`, and at the third position after each prefix of
//! `THIRD_BYTE_AFTER`; each such path also follows the origin `ORIGIN` as an
//! absolute URI.

use super::*;
use lets_expect::lets_expect;

const ORIGIN: &str = "http://example.test:8080";
const TAILS: [&[u8]; 4] = [b"", b"/h", b"\\h", b"h"];
const THIRD_BYTE_AFTER: [&[u8]; 3] = [b"/a", b"//", b"/\\"];

/// Each byte that `HeaderValue::from_bytes` accepts as a value of its own.
fn header_bytes() -> Vec<u8> {
    (0..=u8::MAX)
        .filter(|byte| HeaderValue::from_bytes(&[*byte]).is_ok())
        .collect()
}

fn paths() -> Vec<Vec<u8>> {
    let bytes = header_bytes();
    let mut paths = Vec::new();
    for first in &bytes {
        paths.push(vec![*first]);
        for second in &bytes {
            for tail in TAILS {
                paths.push([&[*first, *second][..], tail].concat());
            }
        }
    }
    for prefix in THIRD_BYTE_AFTER {
        for third in &bytes {
            for tail in TAILS {
                paths.push([prefix, &[*third][..], tail].concat());
            }
        }
    }
    paths
}

#[derive(Clone, Copy, Debug)]
enum Form {
    Path,
    AbsoluteUri,
}

fn values(form: Form) -> Vec<Vec<u8>> {
    match form {
        Form::Path => paths(),
        Form::AbsoluteUri => paths()
            .into_iter()
            .map(|path| [ORIGIN.as_bytes(), &path].concat())
            .collect(),
    }
}

fn emitted(value: &[u8]) -> Option<HeaderValue> {
    let origin = Origin {
        scheme: "http".to_owned(),
        host: "example.test:8080".to_owned(),
    };
    same_origin_location(Some(&origin), &HeaderValue::from_bytes(value).unwrap())
}

/// The reference that `value` of `form` names: the value itself for a path,
/// and the path and query that [`Uri`] reads for an absolute URI.
fn read(form: Form, value: &[u8]) -> Option<Vec<u8>> {
    match form {
        Form::Path => Some(value.to_vec()),
        Form::AbsoluteUri => {
            let uri = std::str::from_utf8(value).ok()?.parse::<Uri>().ok()?;
            Some(uri.path_and_query()?.as_str().as_bytes().to_vec())
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Property {
    ResolvesInsideTheOrigin,
    IsEmittedAgainAsItIs,
    IsTheReferenceRead,
}

/// Each value of `form` whose emitted reference breaks `property`, as
/// `value -> reference`, escaped.
fn breaches(form: Form, property: Property) -> Vec<String> {
    let base = url::Url::parse(&format!("{ORIGIN}/")).unwrap();
    values(form)
        .into_iter()
        .filter_map(|value| {
            let reference = emitted(&value)?;
            let holds = match property {
                Property::ResolvesInsideTheOrigin => reference
                    .to_str()
                    .ok()
                    .and_then(|text| base.join(text).ok())
                    .is_some_and(|resolved| resolved.origin() == base.origin()),
                Property::IsEmittedAgainAsItIs => {
                    emitted(reference.as_bytes()).as_ref() == Some(&reference)
                }
                Property::IsTheReferenceRead => {
                    read(form, &value).as_deref() == Some(reference.as_bytes())
                }
            };
            (!holds).then(|| {
                format!(
                    "{} -> {}",
                    value.escape_ascii(),
                    reference.as_bytes().escape_ascii()
                )
            })
        })
        .collect()
}

lets_expect! {
    expect(breaches(form, property)) as the_references_emitted_for_a_header_value {
        when the_value_is_a_path {
            let form = Form::Path;
            when the_reference_is_resolved_against_the_origin {
                let property = Property::ResolvesInsideTheOrigin;
                to stay_inside_the_origin { equal(Vec::<String>::new()) }
            }
            when the_reference_is_given_again {
                let property = Property::IsEmittedAgainAsItIs;
                to are_emitted_again_as_they_are { equal(Vec::<String>::new()) }
            }
            when the_reference_is_set_beside_the_value {
                let property = Property::IsTheReferenceRead;
                to are_the_reference_that_the_value_names { equal(Vec::<String>::new()) }
            }
        }
        when the_value_is_an_absolute_uri_of_the_origin {
            let form = Form::AbsoluteUri;
            when the_reference_is_resolved_against_the_origin {
                let property = Property::ResolvesInsideTheOrigin;
                to stay_inside_the_origin { equal(Vec::<String>::new()) }
            }
            when the_reference_is_given_again {
                let property = Property::IsEmittedAgainAsItIs;
                to are_emitted_again_as_they_are { equal(Vec::<String>::new()) }
            }
            when the_reference_is_set_beside_the_value {
                let property = Property::IsTheReferenceRead;
                to are_the_reference_that_the_value_names { equal(Vec::<String>::new()) }
            }
        }
    }
}

/// The bytes of `header_bytes` that a path keeps as it is when the byte
/// follows `prefix` and precedes `h`.
fn kept_bytes(prefix: &str) -> Vec<char> {
    header_bytes()
        .into_iter()
        .filter(|byte| {
            let value = [prefix.as_bytes(), &[*byte][..], b"h"].concat();
            emitted(&value).is_some_and(|reference| reference.as_bytes() == value)
        })
        .map(char::from)
        .collect()
}

/// The printable ASCII characters, `!` to `~`, other than `except`.
fn printable_ascii_except(except: &str) -> Vec<char> {
    ('!'..='~')
        .filter(|character| !except.contains(*character))
        .collect()
}

lets_expect! {
    expect(kept_bytes(prefix)) as the_bytes_that_a_path_keeps {
        when the_byte_begins_the_path {
            let prefix = "";
            to are_only_a_slash { equal(vec!['/']) }
        }
        when the_byte_follows_the_leading_slash {
            let prefix = "/";
            to are_the_printable_ascii_bytes_but_a_slash_and_a_backslash {
                equal(printable_ascii_except("/\\"))
            }
        }
        when the_byte_follows_a_byte_of_the_first_segment {
            let prefix = "/a";
            to are_the_printable_ascii_bytes { equal(printable_ascii_except("")) }
        }
    }
}
