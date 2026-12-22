use super::*;
use crate::files::Precompressed;
use crate::tests::support::http;
use lets_expect::*;

/// `Sun, 06 Nov 1994 08:49:37 GMT`, the `Last-Modified` of the validators
/// of the specs below, and the dates around it.
const MODIFIED: &str = "Sun, 06 Nov 1994 08:49:37 GMT";
const EARLIER: &str = "Sun, 06 Nov 1994 08:49:36 GMT";
const LATER: &str = "Sun, 06 Nov 1994 08:49:38 GMT";

/// The validators `ETag: "e"` and `Last-Modified:` [`MODIFIED`] when
/// `validated` holds, and else none.
fn validators(validated: bool) -> Validators {
    if validated {
        Validators {
            etag: Some(EntityTag::strong("e".to_owned())),
            last_modified: Some(MODIFIED.parse().unwrap()),
        }
    } else {
        Validators {
            etag: None,
            last_modified: None,
        }
    }
}

/// The [`Decision`] for a request with `method` and the header lines
/// `headers`, in order, for a representation of `len` bytes with the
/// [`validators`] of `validated`, with `base` as its status.
fn decision(
    method: Method,
    headers: Vec<(&'static str, &'static [u8])>,
    base: u16,
    len: u64,
    validated: bool,
) -> Decision {
    let mut request = ntex::web::test::TestRequest::default().method(method);
    for (name, value) in headers {
        request = request.header(name, HeaderValue::from_bytes(value).unwrap());
    }
    decide(
        &Conditions::of(&request.to_http_request()),
        StatusCode::from_u16(base).unwrap(),
        len,
        &validators(validated),
    )
}

/// The [`decision`]s of [`decisions`].
#[derive(Debug, PartialEq)]
struct Decisions {
    /// The decision for the request.
    request: Decision,
    /// The decision for a `HEAD` with the same header lines.
    head: Decision,
}

/// The [`decision`] for a request with `method` and the [`decision`] for a
/// `HEAD` with the same header lines, for the same representation.
fn decisions(
    method: Method,
    headers: Vec<(&'static str, &'static [u8])>,
    base: u16,
    len: u64,
    validated: bool,
) -> Decisions {
    Decisions {
        request: decision(method, headers.clone(), base, len, validated),
        head: decision(Method::HEAD, headers, base, len, validated),
    }
}

/// The decision for the request is `expected`, and the decision for a
/// `HEAD` with its header lines is `expected` too, or [`Decision::Full`]
/// when `expected` is a [`Decision::Partial`] or [`Decision::Unsatisfiable`].
fn head_and_get_agree(expected: Decision) -> impl Fn(&Decisions) -> AssertionResult {
    let to_head = match expected {
        Decision::Partial { .. } | Decision::Unsatisfiable => Decision::Full,
        other => other,
    };
    equal(Decisions {
        request: expected,
        head: to_head,
    })
}

/// The decision for the request is `expected`.
fn be_the_decision(expected: Decision) -> impl Fn(&Decisions) -> AssertionResult {
    move |decisions| equal(expected)(&decisions.request)
}

fn partial(start: u64, end: u64) -> Decision {
    Decision::Partial { start, end }
}

fn unsatisfiable(size: u64) -> FileRefusal {
    FileRefusal::RangeNotSatisfiable { size }
}

lets_expect! {
    expect(decisions(method, headers, base, len, validated)) as the_conditional_decision {
        let method = Method::GET;
        let headers = Vec::new();
        let base = 200;
        let len = 6;
        let validated = true;

        to is_the_representation { head_and_get_agree(Decision::Full) }

        when the_base_status_is_another_success {
            let base = 201;
            to is_the_representation { head_and_get_agree(Decision::Full) }
            when the_request_has_a_range {
                let headers = vec![("range", b"bytes=1-2".as_slice())];
                to is_the_representation { head_and_get_agree(Decision::Full) }
            }
            when the_request_has_a_failed_precondition {
                let headers = vec![("if-match", b"\"x\"".as_slice())];
                to is_a_failed_precondition { head_and_get_agree(Decision::PreconditionFailed) }
            }
        }
        when the_base_status_is_a_redirection {
            let base = 302;
            to is_the_representation { head_and_get_agree(Decision::Full) }
            when the_request_has_if_none_match {
                let headers = vec![("if-none-match", b"*".as_slice())];
                to is_the_status_without_content { head_and_get_agree(Decision::Bare) }
                when it_is_not_utf_8 {
                    let headers = vec![("if-none-match", b"\"\xff\"".as_slice())];
                    to is_the_status_without_content { head_and_get_agree(Decision::Bare) }
                }
            }
            when the_request_has_if_match {
                let headers = vec![("if-match", b"\"x\"".as_slice())];
                to is_the_status_without_content { head_and_get_agree(Decision::Bare) }
                when it_is_not_utf_8 {
                    let headers = vec![("if-match", b"\"\xff\"".as_slice())];
                    to is_the_status_without_content { head_and_get_agree(Decision::Bare) }
                }
            }
            when the_request_has_if_modified_since {
                let headers = vec![("if-modified-since", LATER.as_bytes())];
                to is_the_status_without_content { head_and_get_agree(Decision::Bare) }
                when it_is_repeated {
                    let headers = vec![("if-modified-since", LATER.as_bytes()), ("if-modified-since", EARLIER.as_bytes())];
                    to is_the_status_without_content { head_and_get_agree(Decision::Bare) }
                }
            }
            when the_request_has_if_unmodified_since {
                let headers = vec![("if-unmodified-since", EARLIER.as_bytes())];
                to is_the_status_without_content { head_and_get_agree(Decision::Bare) }
                when it_is_repeated {
                    let headers = vec![("if-unmodified-since", EARLIER.as_bytes()), ("if-unmodified-since", LATER.as_bytes())];
                    to is_the_status_without_content { head_and_get_agree(Decision::Bare) }
                }
            }
            when the_request_has_a_range {
                let headers = vec![("range", b"bytes=1-2".as_slice())];
                to is_the_status_without_content { head_and_get_agree(Decision::Bare) }
                when it_has_a_character_outside_ascii {
                    let headers = vec![("range", b"bytes=1-2\xc2\xa0".as_slice())];
                    to is_the_status_without_content { head_and_get_agree(Decision::Bare) }
                }
                when its_unit_is_another {
                    let headers = vec![("range", b"pages=0-1".as_slice())];
                    to is_the_status_without_content { head_and_get_agree(Decision::Bare) }
                }
            }
            when the_request_has_only_if_range {
                let headers = vec![("if-range", b"\"e\"".as_slice())];
                to is_the_representation { head_and_get_agree(Decision::Full) }
            }
        }
        when the_base_status_is_an_error {
            let base = 418;
            let headers = vec![("if-match", b"\"x\"".as_slice()), ("range", b"bytes=1-2".as_slice())];
            to is_the_representation { head_and_get_agree(Decision::Full) }
        }

        when the_request_has_if_match {
            when it_is_any_tag {
                let headers = vec![("if-match", b"*".as_slice())];
                to is_the_representation { head_and_get_agree(Decision::Full) }
            }
            when it_names_the_tag {
                let headers = vec![("if-match", b"\"e\"".as_slice())];
                to is_the_representation { head_and_get_agree(Decision::Full) }
                when the_representation_has_no_validators {
                    let validated = false;
                    to is_a_failed_precondition { head_and_get_agree(Decision::PreconditionFailed) }
                }
            }
            when it_names_the_tag_after_another_in_its_list {
                let headers = vec![("if-match", b"\"x\", \"e\"".as_slice())];
                to is_the_representation { head_and_get_agree(Decision::Full) }
            }
            when it_names_the_tag_on_its_second_line {
                let headers = vec![("if-match", b"\"x\"".as_slice()), ("if-match", b"\"e\"".as_slice())];
                to is_the_representation { head_and_get_agree(Decision::Full) }
            }
            when it_names_the_tag_as_weak {
                let headers = vec![("if-match", b"W/\"e\"".as_slice())];
                to is_a_failed_precondition { head_and_get_agree(Decision::PreconditionFailed) }
            }
            when it_names_another_tag {
                let headers = vec![("if-match", b"\"x\"".as_slice())];
                to is_a_failed_precondition { head_and_get_agree(Decision::PreconditionFailed) }
            }
            when it_names_another_tag_outside_ascii {
                let headers = vec![("if-match", b"\"\xc3\xa9\"".as_slice())];
                to is_a_failed_precondition { head_and_get_agree(Decision::PreconditionFailed) }
            }
            when it_has_no_tag {
                let headers = vec![("if-match", b"x".as_slice())];
                to is_a_failed_precondition { head_and_get_agree(Decision::PreconditionFailed) }
            }
            when it_is_not_utf_8 {
                let headers = vec![("if-match", b"\"\xff\"".as_slice())];
                to is_ignored { head_and_get_agree(Decision::Full) }
            }
        }

        when the_request_has_if_unmodified_since {
            when it_is_before_the_last_modification {
                let headers = vec![("if-unmodified-since", EARLIER.as_bytes())];
                to is_a_failed_precondition { head_and_get_agree(Decision::PreconditionFailed) }
                when the_representation_has_no_validators {
                    let validated = false;
                    to is_the_representation { head_and_get_agree(Decision::Full) }
                }
                when the_request_also_has_if_match {
                    let headers = vec![("if-match", b"*".as_slice()), ("if-unmodified-since", EARLIER.as_bytes())];
                    to is_the_representation { head_and_get_agree(Decision::Full) }
                }
                when the_request_also_has_an_if_match_that_is_not_utf_8 {
                    let headers = vec![("if-match", b"\"\xff\"".as_slice()), ("if-unmodified-since", EARLIER.as_bytes())];
                    to is_the_representation { head_and_get_agree(Decision::Full) }
                }
            }
            when it_is_the_last_modification {
                let headers = vec![("if-unmodified-since", MODIFIED.as_bytes())];
                to is_the_representation { head_and_get_agree(Decision::Full) }
            }
            when it_is_repeated {
                let headers = vec![("if-unmodified-since", EARLIER.as_bytes()), ("if-unmodified-since", LATER.as_bytes())];
                to is_ignored { head_and_get_agree(Decision::Full) }
            }
            when it_is_not_a_date {
                let headers = vec![("if-unmodified-since", b"yesterday".as_slice())];
                to is_ignored { head_and_get_agree(Decision::Full) }
            }
        }

        when the_request_has_if_none_match {
            when it_is_any_tag {
                let headers = vec![("if-none-match", b"*".as_slice())];
                to is_not_modified { head_and_get_agree(Decision::NotModified) }
                when the_representation_has_no_validators {
                    let validated = false;
                    to is_not_modified { head_and_get_agree(Decision::NotModified) }
                }
                when the_method_is_head {
                    let method = Method::HEAD;
                    to is_not_modified { be_the_decision(Decision::NotModified) }
                }
                when the_method_is_neither_get_nor_head {
                    let method = Method::POST;
                    to is_a_failed_precondition { be_the_decision(Decision::PreconditionFailed) }
                }
            }
            when it_names_the_tag {
                let headers = vec![("if-none-match", b"\"e\"".as_slice())];
                to is_not_modified { head_and_get_agree(Decision::NotModified) }
                when the_representation_has_no_validators {
                    let validated = false;
                    to is_the_representation { head_and_get_agree(Decision::Full) }
                }
            }
            when it_names_the_tag_as_weak {
                let headers = vec![("if-none-match", b"W/\"e\"".as_slice())];
                to is_not_modified { head_and_get_agree(Decision::NotModified) }
            }
            when it_names_another_tag {
                let headers = vec![("if-none-match", b"\"x\"".as_slice())];
                to is_the_representation { head_and_get_agree(Decision::Full) }
            }
            when it_has_no_tag {
                let headers = vec![("if-none-match", b"x".as_slice())];
                to is_the_representation { head_and_get_agree(Decision::Full) }
            }
            when it_is_not_utf_8 {
                let headers = vec![("if-none-match", b"\"\xff\"".as_slice())];
                to is_ignored { head_and_get_agree(Decision::Full) }
            }
        }

        when the_request_has_if_modified_since {
            when it_is_after_the_last_modification {
                let headers = vec![("if-modified-since", LATER.as_bytes())];
                to is_not_modified { head_and_get_agree(Decision::NotModified) }
                when the_method_is_head {
                    let method = Method::HEAD;
                    to is_not_modified { be_the_decision(Decision::NotModified) }
                }
                when the_method_is_neither_get_nor_head {
                    let method = Method::POST;
                    to is_the_representation { be_the_decision(Decision::Full) }
                }
                when the_representation_has_no_validators {
                    let validated = false;
                    to is_the_representation { head_and_get_agree(Decision::Full) }
                }
                when the_request_also_has_if_none_match {
                    let headers = vec![("if-none-match", b"\"x\"".as_slice()), ("if-modified-since", LATER.as_bytes())];
                    to is_the_representation { head_and_get_agree(Decision::Full) }
                }
                when the_request_also_has_an_if_none_match_without_a_tag {
                    let headers = vec![("if-none-match", b"x".as_slice()), ("if-modified-since", LATER.as_bytes())];
                    to is_the_representation { head_and_get_agree(Decision::Full) }
                }
                when the_request_also_has_an_if_none_match_that_is_not_utf_8 {
                    let headers = vec![("if-none-match", b"\"\xff\"".as_slice()), ("if-modified-since", LATER.as_bytes())];
                    to is_the_representation { head_and_get_agree(Decision::Full) }
                }
            }
            when it_is_the_last_modification {
                let headers = vec![("if-modified-since", MODIFIED.as_bytes())];
                to is_not_modified { head_and_get_agree(Decision::NotModified) }
            }
            when it_is_before_the_last_modification {
                let headers = vec![("if-modified-since", EARLIER.as_bytes())];
                to is_the_representation { head_and_get_agree(Decision::Full) }
            }
            when it_is_repeated {
                let headers = vec![("if-modified-since", LATER.as_bytes()), ("if-modified-since", EARLIER.as_bytes())];
                to is_ignored { head_and_get_agree(Decision::Full) }
            }
            when it_is_not_a_date {
                let headers = vec![("if-modified-since", b"tomorrow".as_slice())];
                to is_ignored { head_and_get_agree(Decision::Full) }
            }
        }

        when a_failed_if_match_meets_a_matching_if_none_match {
            let headers = vec![("if-match", b"\"x\"".as_slice()), ("if-none-match", b"*".as_slice())];
            to is_a_failed_precondition { head_and_get_agree(Decision::PreconditionFailed) }
        }
        when a_failed_if_unmodified_since_meets_a_current_if_modified_since {
            let headers = vec![("if-unmodified-since", EARLIER.as_bytes()), ("if-modified-since", LATER.as_bytes())];
            to is_a_failed_precondition { head_and_get_agree(Decision::PreconditionFailed) }
        }
        when a_matching_if_none_match_meets_an_unsatisfiable_range {
            let headers = vec![("if-none-match", b"*".as_slice()), ("range", b"bytes=99-".as_slice())];
            to is_not_modified { head_and_get_agree(Decision::NotModified) }
        }

        when the_request_has_a_range {
            let headers = vec![("range", b"bytes=1-2".as_slice())];
            to is_its_part { head_and_get_agree(partial(1, 2)) }
            when the_method_is_head {
                let method = Method::HEAD;
                to is_the_representation { be_the_decision(Decision::Full) }
            }
            when the_method_is_neither_get_nor_head {
                let method = Method::POST;
                to is_the_representation { be_the_decision(Decision::Full) }
            }
            when it_has_no_end {
                let headers = vec![("range", b"bytes=2-".as_slice())];
                to is_the_part_to_the_end { head_and_get_agree(partial(2, 5)) }
            }
            when it_ends_past_the_representation {
                let headers = vec![("range", b"bytes=4-100".as_slice())];
                to is_the_part_to_the_end { head_and_get_agree(partial(4, 5)) }
            }
            when it_covers_the_representation {
                let headers = vec![("range", b"bytes=0-5".as_slice())];
                to is_a_part_that_covers_it { head_and_get_agree(partial(0, 5)) }
            }
            when it_is_a_suffix {
                let headers = vec![("range", b"bytes=-2".as_slice())];
                to is_the_last_bytes { head_and_get_agree(partial(4, 5)) }
                when it_is_longer_than_the_representation {
                    let headers = vec![("range", b"bytes=-10".as_slice())];
                    to is_a_part_that_covers_it { head_and_get_agree(partial(0, 5)) }
                }
                when it_is_empty {
                    let headers = vec![("range", b"bytes=-0".as_slice())];
                    to is_not_satisfiable { head_and_get_agree(Decision::Unsatisfiable) }
                }
                when the_representation_is_empty {
                    let len = 0;
                    to is_the_empty_representation { head_and_get_agree(Decision::Full) }
                }
            }
            when it_starts_at_the_end_of_the_representation {
                let headers = vec![("range", b"bytes=6-".as_slice())];
                to is_not_satisfiable { head_and_get_agree(Decision::Unsatisfiable) }
                when the_representation_is_empty {
                    let headers = vec![("range", b"bytes=0-0".as_slice())];
                    let len = 0;
                    to is_not_satisfiable { head_and_get_agree(Decision::Unsatisfiable) }
                }
            }
            when an_unsatisfiable_range_comes_before_a_satisfiable_one {
                let headers = vec![("range", b"bytes=1000-2000,0-10".as_slice())];
                let len = 100;
                to is_the_satisfiable_one { head_and_get_agree(partial(0, 10)) }
            }
            when an_empty_suffix_comes_before_a_satisfiable_range {
                let headers = vec![("range", b"bytes=-0,1-2".as_slice())];
                to is_the_satisfiable_one { head_and_get_agree(partial(1, 2)) }
            }
            when it_is_repeated {
                let headers = vec![("range", b"bytes=1-2".as_slice()), ("range", b"bytes=3-4".as_slice())];
                to is_the_part_of_its_first_line { head_and_get_agree(partial(1, 2)) }
            }
            when its_range_has_whitespace_around_its_dash {
                let headers = vec![("range", b"bytes=1 - 2".as_slice())];
                to is_its_part { head_and_get_agree(partial(1, 2)) }
            }
            when its_set_has_empty_elements {
                let headers = vec![("range", b"bytes=, 1-2 ,".as_slice())];
                to is_its_part { head_and_get_agree(partial(1, 2)) }
            }
            when its_unit_is_in_another_case {
                let headers = vec![("range", b"Bytes=0-1".as_slice())];
                to is_its_part { head_and_get_agree(partial(0, 1)) }
            }
            when its_unit_is_another {
                let headers = vec![("range", b"pages=0-1".as_slice())];
                to is_the_representation { head_and_get_agree(Decision::Full) }
            }
            when its_set_has_no_range {
                let headers = vec![("range", b"bytes=".as_slice())];
                to is_not_satisfiable { head_and_get_agree(Decision::Unsatisfiable) }
            }
            when it_ends_before_it_starts {
                let headers = vec![("range", b"bytes=2-1".as_slice())];
                to is_not_satisfiable { head_and_get_agree(Decision::Unsatisfiable) }
            }
            when a_later_member_is_not_a_range {
                let headers = vec![("range", b"bytes=0-1,x".as_slice())];
                to is_not_satisfiable { head_and_get_agree(Decision::Unsatisfiable) }
            }
            when it_ends_past_the_largest_number {
                let headers = vec![("range", b"bytes=0-99999999999999999999999".as_slice())];
                to is_the_part_to_the_end { head_and_get_agree(partial(0, 5)) }
            }
            when it_starts_past_the_largest_number {
                let headers = vec![("range", b"bytes=99999999999999999999999-".as_slice())];
                to is_not_satisfiable { head_and_get_agree(Decision::Unsatisfiable) }
            }
            when it_has_no_unit {
                let headers = vec![("range", b"0-1".as_slice())];
                to is_not_satisfiable { head_and_get_agree(Decision::Unsatisfiable) }
            }
            when it_has_a_character_outside_ascii {
                let headers = vec![("range", b"bytes=1-2\xc2\xa0".as_slice())];
                to is_not_satisfiable { head_and_get_agree(Decision::Unsatisfiable) }
            }
            when the_request_has_if_range {
                when it_is_the_tag {
                    let headers = vec![("range", b"bytes=1-2".as_slice()), ("if-range", b"\"e\"".as_slice())];
                    to is_its_part { head_and_get_agree(partial(1, 2)) }
                    when the_representation_has_no_validators {
                        let validated = false;
                        to is_the_representation { head_and_get_agree(Decision::Full) }
                    }
                    when the_range_has_a_character_outside_ascii {
                        let headers = vec![("range", b"bytes=1-2\xc2\xa0".as_slice()), ("if-range", b"\"e\"".as_slice())];
                        to is_not_satisfiable { head_and_get_agree(Decision::Unsatisfiable) }
                    }
                }
                when it_is_another_tag {
                    let headers = vec![("range", b"bytes=1-2".as_slice()), ("if-range", b"\"x\"".as_slice())];
                    to is_the_representation { head_and_get_agree(Decision::Full) }
                    when the_range_is_not_satisfiable {
                        let headers = vec![("range", b"bytes=99-".as_slice()), ("if-range", b"\"x\"".as_slice())];
                        to is_the_representation { head_and_get_agree(Decision::Full) }
                    }
                    when the_range_has_a_character_outside_ascii {
                        let headers = vec![("range", b"bytes=1-2\xc2\xa0".as_slice()), ("if-range", b"\"x\"".as_slice())];
                        to is_the_representation { head_and_get_agree(Decision::Full) }
                    }
                }
                when it_is_another_tag_before_the_tag_on_its_next_line {
                    let headers = vec![("range", b"bytes=1-2".as_slice()), ("if-range", b"\"x\"".as_slice()), ("if-range", b"\"e\"".as_slice())];
                    to is_the_representation { head_and_get_agree(Decision::Full) }
                }
                when it_is_not_utf_8 {
                    let headers = vec![("range", b"bytes=1-2".as_slice()), ("if-range", b"\"\xff\"".as_slice())];
                    to is_the_representation { head_and_get_agree(Decision::Full) }
                }
                when it_is_the_tag_as_weak {
                    let headers = vec![("range", b"bytes=1-2".as_slice()), ("if-range", b"W/\"e\"".as_slice())];
                    to is_the_representation { head_and_get_agree(Decision::Full) }
                }
                when it_is_the_date_of_the_last_modification {
                    let headers = vec![("range", b"bytes=1-2".as_slice()), ("if-range", MODIFIED.as_bytes())];
                    to is_its_part { head_and_get_agree(partial(1, 2)) }
                    when the_representation_has_no_validators {
                        let validated = false;
                        to is_the_representation { head_and_get_agree(Decision::Full) }
                    }
                }
                when it_is_an_earlier_date {
                    let headers = vec![("range", b"bytes=1-2".as_slice()), ("if-range", EARLIER.as_bytes())];
                    to is_the_representation { head_and_get_agree(Decision::Full) }
                }
                when it_is_a_later_date {
                    let headers = vec![("range", b"bytes=1-2".as_slice()), ("if-range", LATER.as_bytes())];
                    to is_the_representation { head_and_get_agree(Decision::Full) }
                }
                when it_is_neither_a_tag_nor_a_date {
                    let headers = vec![("range", b"bytes=1-2".as_slice()), ("if-range", b"now".as_slice())];
                    to is_the_representation { head_and_get_agree(Decision::Full) }
                }
            }
        }
    }
}

/// The `If-Match` and the `If-None-Match` that [`Conditions::of`] reads from
/// a `GET` with `lines`, in order, as the lines of each of the two fields.
fn tag_fields(lines: Vec<&'static [u8]>) -> (Field<IfMatch>, Field<IfNoneMatch>) {
    let mut request = ntex::web::test::TestRequest::default();
    for line in lines {
        request = request
            .header("if-match", HeaderValue::from_bytes(line).unwrap())
            .header("if-none-match", HeaderValue::from_bytes(line).unwrap());
    }
    let conditions = Conditions::of(&request.to_http_request());
    (conditions.if_match, conditions.if_none_match)
}

/// Both fields read as the list `tags`.
fn listed(tags: Vec<EntityTag>) -> (Field<IfMatch>, Field<IfNoneMatch>) {
    (
        Field::Read(IfMatch::Items(tags.clone())),
        Field::Read(IfNoneMatch::Items(tags)),
    )
}

fn strong(tag: &str) -> EntityTag {
    EntityTag::strong(tag.to_owned())
}

lets_expect! {
    expect(tag_fields(lines)) as the_tags_of_an_if_match_or_if_none_match {
        let lines: Vec<&'static [u8]> = vec![b"\"e\""];

        to are_its_tag { equal(listed(vec![strong("e")])) }
        when its_tag_is_weak {
            let lines: Vec<&'static [u8]> = vec![b"W/\"e\""];
            to are_its_weak_tag { equal(listed(vec![EntityTag::weak("e".to_owned())])) }
        }
        when its_tag_is_outside_ascii {
            let lines: Vec<&'static [u8]> = vec![b"\"\xc3\xa9\""];
            to are_that_tag { equal(listed(vec![strong("é")])) }
        }
        when it_has_tags_on_two_lines {
            let lines: Vec<&'static [u8]> = vec![b"\"x\"", b"\"e\""];
            to are_both_in_their_order { equal(listed(vec![strong("x"), strong("e")])) }
        }
        when an_element_of_its_list_is_not_a_tag {
            let lines: Vec<&'static [u8]> = vec![b"x, \"e\""];
            to are_the_tag_of_the_other_element { equal(listed(vec![strong("e")])) }
        }
        when no_element_of_its_list_is_a_tag {
            let lines: Vec<&'static [u8]> = vec![b"x"];
            to are_a_list_without_tags { equal(listed(Vec::new())) }
        }
        when a_tag_of_its_list_has_a_comma {
            let lines: Vec<&'static [u8]> = vec![b"\"a,b\", \"e\""];
            to are_that_tag_and_the_other { equal(listed(vec![strong("a,b"), strong("e")])) }
        }
        when one_quote_precedes_its_only_comma {
            let lines: Vec<&'static [u8]> = vec![b"\"x, \"e\""];
            to are_a_list_without_tags { equal(listed(Vec::new())) }
        }
        when it_is_any_tag {
            let lines: Vec<&'static [u8]> = vec![b"*"];
            to are_any_tag { equal((Field::Read(IfMatch::Any), Field::Read(IfNoneMatch::Any))) }
            when it_is_on_two_lines {
                let lines: Vec<&'static [u8]> = vec![b"*", b"*"];
                to are_a_list_without_tags { equal(listed(Vec::new())) }
            }
        }
        when it_is_not_utf_8 {
            let lines: Vec<&'static [u8]> = vec![b"\"\xff\""];
            to are_unread { equal((Field::Unread, Field::Unread)) }
        }
        when the_request_has_neither_field {
            let lines: Vec<&'static [u8]> = Vec::new();
            to are_absent { equal((Field::Absent, Field::Absent)) }
        }
    }
}

/// The [`ranges`] of the line `value` of `Range`.
fn ranges_of(value: &'static [u8]) -> Ranges {
    ranges(&HeaderValue::from_bytes(value).unwrap())
}

/// The bytes `first` to `last` of a range.
fn span(first: u64, last: u64) -> Spec {
    Spec::From {
        first,
        last: Some(last),
    }
}

lets_expect! {
    expect(ranges_of(value)) as the_ranges_of_a_range_line {
        let value = b"bytes=1-2".as_slice();

        to are_its_range { equal(Ranges::Bytes(vec![span(1, 2)])) }
        when its_range_has_no_last_byte {
            let value = b"bytes=1-".as_slice();
            to are_the_range_to_the_end { equal(Ranges::Bytes(vec![Spec::From { first: 1, last: None }])) }
        }
        when its_range_is_a_suffix {
            let value = b"bytes=-2".as_slice();
            to are_the_last_bytes { equal(Ranges::Bytes(vec![Spec::Suffix(2)])) }
        }
        when its_set_has_two_ranges {
            let value = b"bytes=1000-2000,0-10".as_slice();
            to are_both_in_their_order { equal(Ranges::Bytes(vec![span(1000, 2000), span(0, 10)])) }
        }
        when its_set_has_empty_elements {
            let value = b"bytes=, 1-2 ,".as_slice();
            to are_its_range { equal(Ranges::Bytes(vec![span(1, 2)])) }
        }
        when its_range_has_whitespace_around_its_dash {
            let value = b"bytes=1 - 2".as_slice();
            to are_its_range { equal(Ranges::Bytes(vec![span(1, 2)])) }
        }
        when its_unit_is_in_another_case {
            let value = b"Bytes=1-2".as_slice();
            to are_its_range { equal(Ranges::Bytes(vec![span(1, 2)])) }
        }
        when a_number_is_past_the_largest {
            let value = b"bytes=0-99999999999999999999999".as_slice();
            to is_read_as_the_largest { equal(Ranges::Bytes(vec![span(0, u64::MAX)])) }
        }
        when its_unit_is_another {
            let value = b"pages=1-2".as_slice();
            to are_of_another_unit { equal(Ranges::OtherUnit) }
        }
        when it_has_a_character_outside_ascii {
            let value = b"bytes=1-2\xc2\xa0".as_slice();
            to are_malformed { equal(Ranges::Malformed) }
            when it_is_in_its_unit {
                let value = b"\xc3\xa9=1-2".as_slice();
                to are_malformed { equal(Ranges::Malformed) }
            }
        }
        when it_is_not_utf_8 {
            let value = b"bytes=1-2\xff".as_slice();
            to are_malformed { equal(Ranges::Malformed) }
        }
        when it_has_no_unit {
            let value = b"1-2".as_slice();
            to are_malformed { equal(Ranges::Malformed) }
        }
        when its_set_has_no_range {
            let value = b"bytes=".as_slice();
            to are_malformed { equal(Ranges::Malformed) }
        }
        when a_member_has_no_dash {
            let value = b"bytes=1-2,x".as_slice();
            to are_malformed { equal(Ranges::Malformed) }
        }
        when its_range_ends_before_it_starts {
            let value = b"bytes=2-1".as_slice();
            to are_malformed { equal(Ranges::Malformed) }
        }
        when its_first_byte_is_not_a_number {
            let value = b"bytes=x-1".as_slice();
            to are_malformed { equal(Ranges::Malformed) }
        }
        when its_last_byte_is_not_a_number {
            let value = b"bytes=1-x".as_slice();
            to are_malformed { equal(Ranges::Malformed) }
        }
        when its_suffix_is_not_a_number {
            let value = b"bytes=-x".as_slice();
            to are_malformed { equal(Ranges::Malformed) }
        }
        when its_suffix_is_empty {
            let value = b"bytes=-".as_slice();
            to are_malformed { equal(Ranges::Malformed) }
            when a_range_follows_it {
                let value = b"bytes=-,1-2".as_slice();
                to are_malformed { equal(Ranges::Malformed) }
            }
        }
        when a_number_has_a_sign {
            let value = b"bytes=+1-2".as_slice();
            to are_malformed { equal(Ranges::Malformed) }
        }
        when its_range_has_a_second_dash {
            let value = b"bytes=1-2-3".as_slice();
            to are_malformed { equal(Ranges::Malformed) }
        }
    }
}

/// The [`if_range`] of the line `value` of `If-Range`.
fn if_range_of(value: &'static [u8]) -> IfRange {
    if_range(&HeaderValue::from_bytes(value).unwrap())
}

lets_expect! {
    expect(if_range_of(value)) as the_value_of_an_if_range_line {
        let value = b"\"e\"".as_slice();

        to is_its_tag { equal(IfRange::Tag(strong("e"))) }
        when it_is_a_date {
            let value = MODIFIED.as_bytes();
            to is_its_date { equal(IfRange::Date(MODIFIED.parse().unwrap())) }
        }
        when it_is_neither_a_tag_nor_a_date {
            let value = b"e".as_slice();
            to is_malformed { equal(IfRange::Malformed) }
        }
        when its_tag_has_a_character_outside_ascii {
            let value = b"\"\xc3\xa9\"".as_slice();
            to is_malformed { equal(IfRange::Malformed) }
        }
        when it_is_not_utf_8 {
            let value = b"\"\xff\"".as_slice();
            to is_malformed { equal(IfRange::Malformed) }
        }
    }
}

/// What a response of [`respond`] carries, other than its body: its status,
/// whether it has an `ETag` and a `Content-Disposition`, the values of its
/// other fields of the representation, and the size of its body.
#[derive(Debug, PartialEq, Eq)]
struct Fields {
    status: u16,
    etag: bool,
    last_modified: Option<String>,
    content_type: Option<String>,
    accept_ranges: Option<String>,
    content_range: Option<String>,
    content_encoding: Option<String>,
    content_disposition: bool,
    size: String,
}

/// The representation of the six bytes `abcdef` of `page.txt`, last
/// modified at [`MODIFIED`] and chosen as `coding` says.
fn page(coding: Coding) -> Representation {
    let root = crate::tests::support::root::TempRoot::new("response_fields");
    let path = root.join("page.txt");
    std::fs::write(&path, "abcdef").unwrap();
    std::fs::File::open(&path)
        .unwrap()
        .set_times(
            std::fs::FileTimes::new()
                .set_modified(UNIX_EPOCH + std::time::Duration::from_secs(784_111_777)),
        )
        .unwrap();
    Representation::of_file(
        Opened::of(std::fs::File::open(&path).unwrap()),
        &path,
        coding,
    )
    .unwrap()
}

/// What [`respond`] gives for `decision`, with the base status `base`, for
/// the [`page`] of `coding`, to a GET with the header lines `headers`.
fn fields(
    decision: Decision,
    base: u16,
    coding: Coding,
    headers: Vec<(&'static str, &'static [u8])>,
) -> Result<Fields, FileRefusal> {
    let representation = page(coding);
    let mut request = ntex::web::test::TestRequest::default();
    for (name, value) in headers {
        request = request.header(name, HeaderValue::from_bytes(value).unwrap());
    }
    let request = request.to_http_request();
    let response = respond(
        representation,
        decision,
        StatusCode::from_u16(base).unwrap(),
        &request,
    )?;
    let headers = response.headers();
    use ntex::http::body::MessageBody as _;
    Ok(Fields {
        status: response.status().as_u16(),
        etag: response.headers().contains_key(header::ETAG),
        last_modified: http::field(headers, header::LAST_MODIFIED),
        content_type: http::field(headers, header::CONTENT_TYPE),
        accept_ranges: http::field(headers, header::ACCEPT_RANGES),
        content_range: http::field(headers, header::CONTENT_RANGE),
        content_encoding: http::field(headers, header::CONTENT_ENCODING),
        content_disposition: response.headers().contains_key(header::CONTENT_DISPOSITION),
        size: format!("{:?}", response.body().size()),
    })
}

/// The fields of the representation of `page.txt`, with `status`,
/// `Content-Range: content_range` when it is set and a body of `size`.
fn represented(status: u16, content_range: Option<&str>, size: &str) -> Fields {
    Fields {
        status,
        etag: true,
        last_modified: Some(MODIFIED.to_owned()),
        content_type: Some("text/plain".to_owned()),
        accept_ranges: Some("bytes".to_owned()),
        content_range: content_range.map(str::to_owned),
        content_encoding: None,
        content_disposition: true,
        size: size.to_owned(),
    }
}

/// `fields` with `Content-Encoding: coding`.
fn encoded(fields: Fields, coding: &str) -> Fields {
    Fields {
        content_encoding: Some(coding.to_owned()),
        ..fields
    }
}

/// The fields of `304` for `page.txt`: its validators, its media type and
/// `Accept-Ranges`, without content.
fn not_modified() -> Fields {
    Fields {
        content_disposition: false,
        ..represented(304, None, "Empty")
    }
}

/// `status` without fields and without content.
fn bare(status: u16) -> Fields {
    Fields {
        status,
        etag: false,
        last_modified: None,
        content_type: None,
        accept_ranges: None,
        content_range: None,
        content_encoding: None,
        content_disposition: false,
        size: "Empty".to_owned(),
    }
}

lets_expect! {
    expect(fields(decision, base, coding, headers)) as the_response_fields {
        let decision = Decision::Full;
        let base = 200;
        let coding = Coding::Identity;
        let headers = Vec::new();

        to are_the_fields_of_the_representation_with_its_bytes {
            equal(Ok(represented(200, None, "Sized(6)")))
        }
        when the_file_is_precompressed {
            let coding = Coding::Precompressed(Precompressed::Br);
            to also_have_its_content_encoding {
                equal(Ok(encoded(represented(200, None, "Sized(6)"), "br")))
            }
            when the_base_status_forbids_content {
                let base = 204;
                to have_no_content_encoding {
                    equal(Ok(represented(204, None, "Sized(6)")))
                }
            }
        }
        when the_file_is_not_negotiated {
            let coding = Coding::NotNegotiated;
            to are_the_fields_of_the_representation_with_its_bytes {
                equal(Ok(represented(200, None, "Sized(6)")))
            }
        }
        when the_base_status_is_another {
            let base = 418;
            to have_that_status { equal(Ok(represented(418, None, "Sized(6)"))) }
        }

        when the_decision_is_a_part {
            let decision = partial(1, 2);
            to have_the_range_of_the_part {
                equal(Ok(represented(206, Some("bytes 1-2/6"), "Sized(2)")))
            }
            when the_part_covers_the_representation {
                let decision = partial(0, 5);
                to are_a_part_that_covers_it {
                    equal(Ok(represented(206, Some("bytes 0-5/6"), "Sized(6)")))
                }
            }
            when the_file_is_precompressed {
                let coding = Coding::Precompressed(Precompressed::Gzip);
                to also_have_its_content_encoding {
                    equal(Ok(encoded(represented(206, Some("bytes 1-2/6"), "Sized(2)"), "gzip")))
                }
            }
            when the_part_is_past_the_end_of_the_file {
                let decision = partial(7, 8);
                to is_unreadable { equal(Err(FileRefusal::Unreadable)) }
            }
        }

        when the_request_has_a_field_that_ntex_files_reads {
            when it_is_if_match {
                let headers = vec![("if-match", b"\"x\"".as_slice())];
                to are_the_fields_of_the_representation_with_its_bytes {
                    equal(Ok(represented(200, None, "Sized(6)")))
                }
                when the_decision_is_a_part {
                    let decision = partial(1, 2);
                    to have_the_range_of_the_part {
                        equal(Ok(represented(206, Some("bytes 1-2/6"), "Sized(2)")))
                    }
                }
            }
            when it_is_if_none_match {
                let headers = vec![("if-none-match", b"*".as_slice())];
                to are_the_fields_of_the_representation_with_its_bytes {
                    equal(Ok(represented(200, None, "Sized(6)")))
                }
                when the_decision_is_a_part {
                    let decision = partial(1, 2);
                    to have_the_range_of_the_part {
                        equal(Ok(represented(206, Some("bytes 1-2/6"), "Sized(2)")))
                    }
                }
            }
            when it_is_if_modified_since {
                let headers = vec![("if-modified-since", LATER.as_bytes())];
                to are_the_fields_of_the_representation_with_its_bytes {
                    equal(Ok(represented(200, None, "Sized(6)")))
                }
            }
            when it_is_if_unmodified_since {
                let headers = vec![("if-unmodified-since", EARLIER.as_bytes())];
                to are_the_fields_of_the_representation_with_its_bytes {
                    equal(Ok(represented(200, None, "Sized(6)")))
                }
            }
            when it_is_another_range {
                let headers = vec![("range", b"bytes=3-4".as_slice())];
                to are_the_fields_of_the_representation_with_its_bytes {
                    equal(Ok(represented(200, None, "Sized(6)")))
                }
                when the_decision_is_a_part {
                    let decision = partial(1, 2);
                    to have_the_range_of_the_part {
                        equal(Ok(represented(206, Some("bytes 1-2/6"), "Sized(2)")))
                    }
                }
            }
        }

        when the_decision_is_not_modified {
            let decision = Decision::NotModified;
            to are_the_validators_and_the_media_type_without_content {
                equal(Ok(not_modified()))
            }
            when the_file_is_precompressed {
                let coding = Coding::Precompressed(Precompressed::Br);
                to have_no_content_encoding {
                    equal(Ok(not_modified()))
                }
            }
        }

        when the_decision_is_the_status_without_content {
            let decision = Decision::Bare;
            let base = 302;
            to are_none { equal(Ok(bare(302))) }
        }

        when the_decision_is_a_failed_precondition {
            let decision = Decision::PreconditionFailed;
            to is_its_refusal { equal(Err(FileRefusal::PreconditionFailed)) }
        }

        when the_decision_is_an_unsatisfiable_range {
            let decision = Decision::Unsatisfiable;
            to is_its_refusal_with_the_length { equal(Err(unsatisfiable(6))) }
        }
    }
}

/// The `ContentEncoding` that marks the response of [`body`] for the
/// [`page`] of `coding`, with `range`.
fn encoding_of_the_body(
    coding: Coding,
    range: Option<(u64, u64)>,
) -> Option<ntex::http::header::ContentEncoding> {
    use ntex::web::BodyEncoding as _;
    let request = ntex::web::test::TestRequest::default().to_http_request();
    body(page(coding), range, &request).unwrap().get_encoding()
}

lets_expect! {
    expect(encoding_of_the_body(coding, range)) as the_encoding_that_marks_the_body {
        let coding = Coding::Identity;
        let range = None;

        to is_none { equal(None) }
        when the_file_is_not_negotiated {
            let coding = Coding::NotNegotiated;
            to is_none { equal(None) }
        }
        when the_file_is_precompressed_with_brotli {
            let coding = Coding::Precompressed(Precompressed::Br);
            to is_its_coding { equal(Some(ntex::http::header::ContentEncoding::Br)) }
        }
        when the_file_is_precompressed_with_gzip {
            let coding = Coding::Precompressed(Precompressed::Gzip);
            to is_its_coding { equal(Some(ntex::http::header::ContentEncoding::Gzip)) }
        }
        when a_range_is_asked {
            let range = Some((1, 2));
            to is_the_identity { equal(Some(ntex::http::header::ContentEncoding::Identity)) }
            when the_file_is_not_negotiated {
                let coding = Coding::NotNegotiated;
                to is_the_identity { equal(Some(ntex::http::header::ContentEncoding::Identity)) }
            }
            when the_file_is_precompressed {
                let coding = Coding::Precompressed(Precompressed::Br);
                to is_the_identity { equal(Some(ntex::http::header::ContentEncoding::Identity)) }
            }
        }
    }
}

/// The media type of [`Representation::of_file`] a file opened for the
/// path `name`, or the kind of its error.
fn media_type_of(name: &Path) -> Result<String, std::io::ErrorKind> {
    let root = crate::tests::support::root::TempRoot::new("media_type_of");
    let path = root.join("page.txt");
    std::fs::write(&path, "abcdef").unwrap();
    Representation::of_file(
        Opened::of(std::fs::File::open(&path).unwrap()),
        name,
        Coding::Identity,
    )
    .map(|representation| representation.media_type.to_string())
    .map_err(|error| error.kind())
}

lets_expect! {
    expect(media_type_of(Path::new(name))) as the_media_type_of_a_representation {
        let name = "page.txt";
        to is_the_media_type_of_its_extension { equal(Ok("text/plain".to_owned())) }
        when the_name_has_no_extension {
            let name = "page";
            to is_a_stream_of_octets { equal(Ok("application/octet-stream".to_owned())) }
        }
        when the_name_has_no_last_component {
            let name = "/";
            to is_the_error_of_ntex_files { equal(Err(std::io::ErrorKind::InvalidInput)) }
        }
    }
}

/// The media type of [`Representation::of_file`] a file opened for a name
/// whose extension is the byte `0xff`, which is not Unicode.
#[cfg(all(test, unix))]
fn media_type_of_a_name_whose_extension_is_not_unicode() -> Result<String, std::io::ErrorKind> {
    use std::os::unix::ffi::OsStrExt as _;
    media_type_of(Path::new(std::ffi::OsStr::from_bytes(b"page.\xff")))
}

#[cfg(all(test, unix))]
lets_expect! {
    expect(media_type_of_a_name_whose_extension_is_not_unicode()) as the_media_type_of_a_representation_whose_extension_is_not_unicode {
        to is_a_stream_of_octets { equal(Ok("application/octet-stream".to_owned())) }
    }
}

/// The fields that [`Validators`] write, as text.
#[derive(Debug, PartialEq)]
struct ValidatorFields {
    /// The `ETag`.
    etag: Option<String>,
    /// The `Last-Modified`.
    last_modified: Option<String>,
}

impl ValidatorFields {
    fn of(validators: Validators) -> Self {
        Self {
            etag: validators.etag.map(|etag| etag.to_string()),
            last_modified: validators.last_modified.map(|date| date.to_string()),
        }
    }
}

/// The `ETag` and the `Last-Modified` of [`Validators::at`] the inode `31`
/// and six bytes, last modified at `modified` when it is set.
fn validators_at(modified: Option<SystemTime>) -> ValidatorFields {
    ValidatorFields::of(Validators::at(31, 6, modified))
}

lets_expect! {
    expect(validators_at(modified)) as the_validators_of_a_file {
        let modified = Some(UNIX_EPOCH + std::time::Duration::from_secs(784_111_777));

        to are_its_tag_and_its_time_of_modification {
            equal(ValidatorFields { etag: Some("\"1f:6:2ebc98a1:0\"".to_owned()), last_modified: Some(MODIFIED.to_owned()) })
        }
        when it_was_modified_within_a_second {
            let modified = Some(UNIX_EPOCH + std::time::Duration::new(784_111_777, 500_000_000));
            to have_the_nanoseconds_in_the_tag_and_the_second_in_the_date {
                equal(ValidatorFields { etag: Some("\"1f:6:2ebc98a1:1dcd6500\"".to_owned()), last_modified: Some(MODIFIED.to_owned()) })
            }
        }
        when it_was_modified_in_the_last_second_of_the_year_9999 {
            let modified = Some(UNIX_EPOCH + std::time::Duration::from_secs(253_402_300_799));
            to are_its_tag_and_its_time_of_modification {
                equal(ValidatorFields { etag: Some("\"1f:6:3afff4417f:0\"".to_owned()), last_modified: Some("Fri, 31 Dec 9999 23:59:59 GMT".to_owned()) })
            }
        }
        when it_was_modified_in_the_year_10000 {
            let modified = Some(UNIX_EPOCH + std::time::Duration::from_secs(253_402_300_800));
            to are_none { equal(ValidatorFields { etag: None, last_modified: None }) }
        }
        when it_was_modified_before_the_epoch {
            let modified = Some(UNIX_EPOCH - std::time::Duration::from_secs(10));
            to are_none { equal(ValidatorFields { etag: None, last_modified: None }) }
        }
        when its_time_of_modification_is_unknown {
            let modified = None;
            to are_none { equal(ValidatorFields { etag: None, last_modified: None }) }
        }
    }
}

/// The `ETag` and the `Last-Modified` of [`Validators::of_record_at`] the
/// [`RecordTag`] of the bytes `record` and an HTML file last modified at
/// `modified` when it is set.
fn validators_of_record(record: &'static [u8], modified: Option<SystemTime>) -> ValidatorFields {
    ValidatorFields::of(Validators::of_record_at(&RecordTag::of(record), modified))
}

lets_expect! {
    expect(validators_of_record(record, modified)) as the_validators_of_a_page_with_a_record {
        let record: &'static [u8] = b"[1,\"d\",201,[]]";
        let modified = Some(UNIX_EPOCH + std::time::Duration::from_secs(784_111_777));

        to are_the_tag_of_its_record_and_its_time_of_modification {
            equal(ValidatorFields { etag: Some("\"0e9e5b3f800fb7ec64fe2e5583401a82\"".to_owned()), last_modified: Some(MODIFIED.to_owned()) })
        }
        when the_record_has_other_bytes {
            let record: &'static [u8] = b"abc";
            to are_the_tag_of_those_bytes_and_its_time_of_modification {
                equal(ValidatorFields { etag: Some("\"ba7816bf8f01cfea414140de5dae2223\"".to_owned()), last_modified: Some(MODIFIED.to_owned()) })
            }
        }
        when the_record_is_empty {
            let record: &'static [u8] = b"";
            to are_the_tag_of_no_bytes_and_its_time_of_modification {
                equal(ValidatorFields { etag: Some("\"e3b0c44298fc1c149afbf4c8996fb924\"".to_owned()), last_modified: Some(MODIFIED.to_owned()) })
            }
        }
        when the_html_was_modified_in_the_last_second_of_the_year_9999 {
            let modified = Some(UNIX_EPOCH + std::time::Duration::from_secs(253_402_300_799));
            to are_the_tag_of_its_record_and_its_time_of_modification {
                equal(ValidatorFields { etag: Some("\"0e9e5b3f800fb7ec64fe2e5583401a82\"".to_owned()), last_modified: Some("Fri, 31 Dec 9999 23:59:59 GMT".to_owned()) })
            }
        }
        when the_html_was_modified_in_the_year_10000 {
            let modified = Some(UNIX_EPOCH + std::time::Duration::from_secs(253_402_300_800));
            to are_the_tag_of_its_record_alone { equal(ValidatorFields { etag: Some("\"0e9e5b3f800fb7ec64fe2e5583401a82\"".to_owned()), last_modified: None }) }
        }
        when the_html_was_modified_before_the_epoch {
            let modified = Some(UNIX_EPOCH - std::time::Duration::from_secs(10));
            to are_the_tag_of_its_record_alone { equal(ValidatorFields { etag: Some("\"0e9e5b3f800fb7ec64fe2e5583401a82\"".to_owned()), last_modified: None }) }
        }
        when the_time_of_modification_of_the_html_is_unknown {
            let modified = None;
            to are_the_tag_of_its_record_alone { equal(ValidatorFields { etag: Some("\"0e9e5b3f800fb7ec64fe2e5583401a82\"".to_owned()), last_modified: None }) }
        }
    }
}

/// The `ETag`s of one file.
#[derive(Debug, PartialEq)]
struct Tags {
    /// The `ETag` of the [`Validators::of`] the status of the file.
    ours: Option<String>,
    /// The `ETag` that `ntex_files::NamedFile` of ntex-files 4.8.5 writes,
    /// with its own validators, for the file to a GET without header fields.
    of_ntex_files: Option<String>,
}

/// The [`Tags`] of a file of the six bytes `abcdef`.
fn tags_of_one_file() -> Tags {
    let root = crate::tests::support::root::TempRoot::new("tags_of_one_file");
    let path = root.join("file.txt");
    std::fs::write(&path, "abcdef").unwrap();
    let ours = Validators::of(&std::fs::metadata(&path).unwrap())
        .etag
        .map(|etag| etag.to_string());
    let request = ntex::web::test::TestRequest::default().to_http_request();
    let response = ntex_files::NamedFile::open(&path)
        .unwrap()
        .into_response(&request);
    Tags {
        ours,
        of_ntex_files: http::field(response.headers(), header::ETAG),
    }
}

/// Both tags are set and equal.
fn be_one_tag(tags: &Tags) -> AssertionResult {
    let Tags {
        ours,
        of_ntex_files,
    } = tags;
    if ours.is_some() && ours == of_ntex_files {
        Ok(())
    } else {
        Err(AssertionError::new(vec![format!(
            "the tag {ours:?} is not the tag {of_ntex_files:?} of ntex-files"
        )]))
    }
}

lets_expect! {
    expect(tags_of_one_file()) as the_tag_of_a_file {
        to is_the_tag_that_ntex_files_writes { be_one_tag }
    }
}

lets_expect! {
    expect(streams(StatusCode::from_u16(status).unwrap(), ranged)) as the_answers_of_ntex_files_that_stream_the_file {
        let ranged = false;
        when the_answer_is_a_200 {
            let status = 200;
            to streams_it { be_true }
            when the_request_asks_for_a_range {
                let ranged = true;
                to does_not_stream_it { be_false }
            }
        }
        when the_answer_is_a_206 {
            let status = 206;
            to does_not_stream_it { be_false }
            when the_request_asks_for_a_range {
                let ranged = true;
                to streams_it { be_true }
            }
        }
        when the_answer_is_a_416_to_a_range {
            let status = 416;
            let ranged = true;
            to does_not_stream_it { be_false }
        }
        when the_answer_is_a_304 {
            let status = 304;
            to does_not_stream_it { be_false }
        }
        when the_answer_is_a_412 {
            let status = 412;
            to does_not_stream_it { be_false }
        }
        when the_answer_is_a_500 {
            let status = 500;
            to does_not_stream_it { be_false }
        }
    }
}

/// Each part `start-end` of the [`page`] of six bytes, `0 <= start <= end
/// <= 5`, for which [`respond`] to a GET without header fields gives other
/// than `206` with `Content-Range: bytes start-end/6`, with what it gives.
fn parts_answered_otherwise() -> Vec<String> {
    let request = ntex::web::test::TestRequest::default().to_http_request();
    (0..6u64)
        .flat_map(|start| (start..6).map(move |end| (start, end)))
        .filter_map(|(start, end)| {
            let answer = respond(
                page(Coding::Identity),
                partial(start, end),
                StatusCode::OK,
                &request,
            )
            .map(|response| {
                (
                    response.status().as_u16(),
                    http::field(response.headers(), header::CONTENT_RANGE),
                )
            });
            let expected = Ok((206, Some(format!("bytes {start}-{end}/6"))));
            (answer != expected).then(|| format!("{start}-{end}: {answer:?}"))
        })
        .collect()
}

lets_expect! {
    expect(parts_answered_otherwise()) as the_parts_of_a_file_not_answered_with_their_range {
        to are_none { equal(Vec::<String>::new()) }
    }
}

/// What `ntex_files::NamedFile` of ntex-files 4.8.5, with its validators
/// turned off as [`body`] turns them off, answers to a GET with the header
/// lines `headers` for the [`page`] file: its status.
fn named_file_without_its_validators(headers: Vec<(&'static str, &'static [u8])>) -> u16 {
    let root = crate::tests::support::root::TempRoot::new("named_file_without_its_validators");
    let path = root.join("page.txt");
    std::fs::write(&path, "abcdef").unwrap();
    let mut request = ntex::web::test::TestRequest::default();
    for (name, value) in headers {
        request = request.header(name, HeaderValue::from_bytes(value).unwrap());
    }
    ntex_files::NamedFile::open(&path)
        .unwrap()
        .use_etag(false)
        .use_last_modified(false)
        .into_response(&request.to_http_request())
        .status()
        .as_u16()
}

// The fields of a request that `NamedFile::into_response` of ntex-files
// 4.8.5 reads, one per context; [`body`] hands it a request with none of
// them but the range that the adapter selected.
lets_expect! {
    expect(named_file_without_its_validators(headers)) as the_answers_of_ntex_files_without_its_validators {
        let headers = Vec::new();
        to are_the_file { equal(200) }
        when the_request_has_if_match_with_a_tag {
            let headers = vec![("if-match", b"\"x\"".as_slice())];
            to are_a_failed_precondition { equal(412) }
        }
        when the_request_has_if_none_match_with_any_tag {
            let headers = vec![("if-none-match", b"*".as_slice())];
            to are_not_modified { equal(304) }
        }
        when the_request_has_if_modified_since {
            let headers = vec![("if-modified-since", LATER.as_bytes())];
            to are_the_file { equal(200) }
        }
        when the_request_has_if_unmodified_since {
            let headers = vec![("if-unmodified-since", EARLIER.as_bytes())];
            to are_the_file { equal(200) }
        }
        when the_request_has_if_range_without_range {
            let headers = vec![("if-range", b"\"x\"".as_slice())];
            to are_the_file { equal(200) }
        }
        when the_request_has_range {
            let headers = vec![("range", b"bytes=3-4".as_slice())];
            to are_a_part { equal(206) }
        }
    }
}

/// What `ntex_files::NamedFile` of ntex-files 4.8.5 answers to a GET with
/// `Range: range` for a file of the six bytes `abcdef`, with its own
/// validators: the status and the `Content-Range`. The adapter asks it only
/// for a part `bytes=start-end` that [`decide`] selected.
fn named_file_answer(range: &'static str) -> (u16, Option<String>) {
    let root = crate::tests::support::root::TempRoot::new("named_file_answer");
    let path = root.join("file.txt");
    std::fs::write(&path, "abcdef").unwrap();
    let request = ntex::web::test::TestRequest::default()
        .header(header::RANGE, range)
        .to_http_request();
    let response = ntex_files::NamedFile::open(&path)
        .unwrap()
        .into_response(&request);
    (
        response.status().as_u16(),
        http::field(response.headers(), header::CONTENT_RANGE),
    )
}

lets_expect! {
    expect(named_file_answer(range)) as the_answers_of_ntex_files_to_ranges {
        let range = "bytes=1-2";
        to are_a_part { equal((206, Some("bytes 1-2/6".to_owned()))) }
        when the_range_is_an_empty_suffix {
            let range = "bytes=-0";
            to are_not_satisfiable { equal((416, Some("bytes */6".to_owned()))) }
        }
        when the_range_covers_the_file {
            let range = "bytes=0-5";
            to are_a_part_of_the_whole_file { equal((206, Some("bytes 0-5/6".to_owned()))) }
        }
        when the_unit_is_in_another_case {
            let range = "Bytes=0-1";
            to are_a_part { equal((206, Some("bytes 0-1/6".to_owned()))) }
        }
        when the_set_has_no_range {
            let range = "bytes=";
            to are_not_satisfiable { equal((416, Some("bytes */6".to_owned()))) }
        }
    }
}

/// An answer of `ntex_files::NamedFile`.
#[cfg(all(test, unix))]
#[derive(Debug, PartialEq)]
struct NamedFileAnswer {
    status: u16,
    /// Its `ETag`.
    etag: Option<String>,
    /// Its `Last-Modified`.
    last_modified: Option<String>,
}

/// What `ntex_files::NamedFile` of ntex-files 4.8.5 answers, with its own
/// validators, to a GET without header fields for a file of six bytes last
/// modified ten seconds before the Unix epoch.
#[cfg(all(test, unix))]
fn named_file_before_the_epoch() -> NamedFileAnswer {
    let root = crate::tests::support::root::TempRoot::new("named_file_before_the_epoch");
    let path = root.join("file.txt");
    std::fs::write(&path, "abcdef").unwrap();
    std::fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_times(
            std::fs::FileTimes::new().set_modified(UNIX_EPOCH - std::time::Duration::from_secs(10)),
        )
        .unwrap();
    let request = ntex::web::test::TestRequest::default().to_http_request();
    let response = ntex_files::NamedFile::open(&path)
        .unwrap()
        .into_response(&request);
    let headers = response.headers();
    NamedFileAnswer {
        status: response.status().as_u16(),
        etag: http::field(headers, header::ETAG),
        last_modified: http::field(headers, header::LAST_MODIFIED),
    }
}

#[cfg(all(test, unix))]
lets_expect! {
    expect(named_file_before_the_epoch()) as the_answer_of_ntex_files_for_a_file_modified_before_the_epoch {
        to is_the_file_without_validators { equal(NamedFileAnswer { status: 200, etag: None, last_modified: None }) }
    }
}

/// The body of the response of [`respond`] for `decision` of the [`page`]
/// chosen as `coding` says, and how many tasks the blocking thread pool
/// started while it was read, from the time the response was built.
fn read_to_its_end(coding: Coding, decision: Decision) -> (String, u64) {
    crate::tests::support::runtime::run(move || async move {
        let request = ntex::web::test::TestRequest::default().to_http_request();
        let response = respond(page(coding), decision, StatusCode::OK, &request).unwrap();
        let system = ntex::rt::System::current();
        let started = system.pool_metrics().tasks;
        let body = ntex::web::test::read_body(response).await;
        (
            String::from_utf8(body.to_vec()).unwrap(),
            system.pool_metrics().tasks - started,
        )
    })
}

lets_expect! {
    expect(read_to_its_end(coding, decision)) as the_body_of_a_file_read_to_its_end {
        let coding = Coding::Identity;
        let decision = Decision::Full;
        to is_read_in_the_blocking_thread_pool { equal(("abcdef".to_owned(), 1)) }
        when a_range_is_selected {
            let decision = partial(1, 2);
            to is_read_in_the_blocking_thread_pool { equal(("bc".to_owned(), 1)) }
        }
        when accept_encoding_was_not_read {
            let coding = Coding::NotNegotiated;
            to is_read_in_the_blocking_thread_pool { equal(("abcdef".to_owned(), 1)) }
            when a_range_is_selected {
                let decision = partial(1, 2);
                to is_read_in_the_blocking_thread_pool { equal(("bc".to_owned(), 1)) }
            }
        }
        when the_brotli_sibling_was_selected {
            let coding = Coding::Precompressed(Precompressed::Br);
            to is_read_in_the_blocking_thread_pool { equal(("abcdef".to_owned(), 1)) }
            when a_range_is_selected {
                let decision = partial(1, 2);
                to is_read_in_the_blocking_thread_pool { equal(("bc".to_owned(), 1)) }
            }
        }
        when the_gzip_sibling_was_selected {
            let coding = Coding::Precompressed(Precompressed::Gzip);
            to is_read_in_the_blocking_thread_pool { equal(("abcdef".to_owned(), 1)) }
            when a_range_is_selected {
                let decision = partial(1, 2);
                to is_read_in_the_blocking_thread_pool { equal(("bc".to_owned(), 1)) }
            }
        }
    }
}

/// The `Content-Disposition` of [`respond`] for [`Decision::Full`] of the
/// six bytes `abcdef` opened for the path `name`, to a GET without header
/// fields, as text.
fn content_disposition_of(name: &'static str) -> Option<String> {
    let root = crate::tests::support::root::TempRoot::new("content_disposition_of");
    let path = root.join("page.txt");
    std::fs::write(&path, "abcdef").unwrap();
    let representation = Representation::of_file(
        Opened::of(std::fs::File::open(&path).unwrap()),
        Path::new(name),
        Coding::Identity,
    )
    .unwrap();
    let request = ntex::web::test::TestRequest::default().to_http_request();
    let response = respond(representation, Decision::Full, StatusCode::OK, &request).unwrap();
    http::field(response.headers(), header::CONTENT_DISPOSITION)
}

lets_expect! {
    expect(content_disposition_of(name)) as the_content_disposition_of_a_file {
        let name = "page.txt";
        to is_inline_with_its_name { equal(Some("inline; filename=\"page.txt\"".to_owned())) }
        when its_name_is_not_ascii {
            let name = "é-=@.txt";
            to also_has_its_name_percent_encoded_in_utf_8 {
                equal(Some("inline; filename=\"é-=@.txt\"; filename*=UTF-8''%C3%A9-%3D%40.txt".to_owned()))
            }
        }
    }
}
