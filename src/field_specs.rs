//! [`text`] gives the readers of header fields in the adapter the text of a
//! field value only when each of its bytes is ASCII.

use super::*;
use lets_expect::lets_expect;

/// What [`text`] gives for a value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Reading {
    /// The bytes of the value, unchanged, as text.
    Its,
    /// Text other than the bytes of the value.
    Other,
    /// No text.
    Unread,
}

/// The [`text`] of the value `bytes`, as an owned string.
fn text_of(bytes: &'static [u8]) -> Option<String> {
    text(&HeaderValue::from_bytes(bytes).unwrap()).map(str::to_owned)
}

/// For each byte `b` that a header value allows, what [`text`] gives for
/// the value `a`, `b`, `z`, as runs `(first, last, reading)` of consecutive
/// bytes with one reading.
fn readings_of_one_byte_between_two_letters() -> Vec<(u8, u8, Reading)> {
    let mut runs: Vec<(u8, u8, Reading)> = Vec::new();
    for byte in 0..=u8::MAX {
        let bytes = [b'a', byte, b'z'];
        let Ok(value) = HeaderValue::from_bytes(&bytes) else {
            continue;
        };
        let reading = match text(&value) {
            Some(text) if text.as_bytes() == bytes => Reading::Its,
            Some(_) => Reading::Other,
            None => Reading::Unread,
        };
        match runs.last_mut() {
            Some((_, last, previous)) if *last + 1 == byte && *previous == reading => *last = byte,
            _ => runs.push((byte, byte, reading)),
        }
    }
    runs
}

lets_expect! {
    expect(readings_of_one_byte_between_two_letters()) as the_text_of_a_value_with_one_byte_between_two_letters {
        to is_the_value_for_a_tab_or_visible_ascii_and_none_for_a_byte_outside_ascii {
            equal(vec![(0x09, 0x09, Reading::Its), (0x20, 0x7e, Reading::Its), (0x80, 0xff, Reading::Unread)])
        }
    }

    expect(text_of(bytes)) as the_text_of_a_field_value {
        let bytes = b"bytes=1-2".as_slice();

        to is_its_bytes { equal(Some("bytes=1-2".to_owned())) }
        when it_is_empty {
            let bytes = b"".as_slice();
            to is_the_empty_text { equal(Some(String::new())) }
        }
        when it_has_a_character_of_two_bytes_outside_ascii {
            let bytes = "caf\u{e9}".as_bytes();
            to is_none { be_none }
        }
        when it_has_a_space_outside_ascii {
            let bytes = "1\u{a0}".as_bytes();
            to is_none { be_none }
        }
        when it_has_a_character_of_three_bytes_outside_ascii {
            let bytes = "\u{ff15}".as_bytes();
            to is_none { be_none }
        }
        when it_has_a_character_of_four_bytes_outside_ascii {
            let bytes = "\u{1f600}".as_bytes();
            to is_none { be_none }
        }
        when it_is_not_utf_8 {
            let bytes = b"\xff".as_slice();
            to is_none { be_none }
        }
    }
}
