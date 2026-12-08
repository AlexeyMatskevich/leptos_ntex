use super::*;
use lets_expect::lets_expect;

/// Each of `weights` with whether `accept_header_includes_html` takes
/// `text/html;q=<weight>` for accepting HTML.
fn html_acceptance_of_each(weights: &[&'static str]) -> Vec<(&'static str, bool)> {
    weights
        .iter()
        .map(|&weight| {
            (
                weight,
                accept_header_includes_html(&format!("text/html;q={weight}")),
            )
        })
        .collect()
}

lets_expect! {
    expect(html_acceptance_of_each(weights)) as the_html_acceptance_by_the_weight_of_its_range {
        let weights: &[&'static str] = &[
            "0", "0.", "0.0", "0.000", "0.001", "0.1", "1", "1.", "1.000",
        ];

        to refuses_html_at_a_weight_of_zero_and_accepts_it_above {
            equal(vec![
                ("0", false),
                ("0.", false),
                ("0.0", false),
                ("0.000", false),
                ("0.001", true),
                ("0.1", true),
                ("1", true),
                ("1.", true),
                ("1.000", true),
            ])
        }

        when the_weight_is_outside_the_qvalue_grammar {
            let weights: &[&'static str] = &[
                "-0", "+0", "+0.5", "-0.5", "0e9", "5e-1", ".0", "00", "0.0000", "0.0001",
                "1.0000", "1.001", "2", "nan", "inf", "not-a-number",
            ];
            to accepts_html_as_for_a_range_without_a_weight {
                equal(vec![
                    ("-0", true),
                    ("+0", true),
                    ("+0.5", true),
                    ("-0.5", true),
                    ("0e9", true),
                    ("5e-1", true),
                    (".0", true),
                    ("00", true),
                    ("0.0000", true),
                    ("0.0001", true),
                    ("1.0000", true),
                    ("1.001", true),
                    ("2", true),
                    ("nan", true),
                    ("inf", true),
                    ("not-a-number", true),
                ])
            }
        }

        when the_weight_is_a_quoted_string {
            let weights: &[&'static str] = &["\"0\"", "\" 0\"", "\"0 \""];
            to reads_the_text_inside_the_quotes_as_the_weight {
                equal(vec![("\"0\"", false), ("\" 0\"", true), ("\"0 \"", true)])
            }

            when a_quoted_pair_escapes_a_digit {
                let weights: &[&'static str] = &[
                    "\"\\0\"",
                    "\"\\0.000\"",
                    "\"0\\.000\"",
                    "\"0.00\\0\"",
                    "\"0\\.5\"",
                ];
                to reads_the_escaped_digit {
                    equal(vec![
                        ("\"\\0\"", false),
                        ("\"\\0.000\"", false),
                        ("\"0\\.000\"", false),
                        ("\"0.00\\0\"", false),
                        ("\"0\\.5\"", true),
                    ])
                }
            }
        }
    }
}

lets_expect! {
    expect(accept_header_includes_html(accept)) as the_html_acceptance_by_the_grammar_of_accept {
        let accept = "text/html; profile=\"a,b\"";

        to reads_a_comma_in_a_quoted_parameter_inside_the_html_range { be_true }

        when a_quoted_pair_escapes_a_quote_before_the_comma {
            let accept = "text/html;profile=\"a\\\",b\"";
            to reads_the_comma_inside_the_html_range { be_true }
        }

        when html_stands_inside_a_quoted_parameter_of_another_range {
            let accept = "application/json;profile=\",text/html,\"";
            to does_not_accept_html { be_false }
        }

        when a_quoted_pair_escapes_a_quote_before_html_inside_a_quoted_parameter {
            let accept = "application/json;profile=\"a\\\", text/html, b\"";
            to does_not_accept_html { be_false }
        }

        when a_quoted_string_is_not_closed_before_html {
            let accept = "application/json;a=\"x, text/html";
            to accepts_html { be_true }
        }

        when a_member_leaves_the_grammar_before_a_quoted_parameter_that_holds_html {
            let accept = "application/json;x;p=\"a, text/html, b\"";
            to accepts_html { be_true }
        }

        when a_quote_in_a_later_member_closes_a_quoted_string_over_html {
            let accept = "application/json;a=\"x, text/html;profile=\"a,b\"";
            to does_not_accept_html { be_false }
        }

        when the_subtype_has_a_suffix {
            let accept = "text/html+json";
            to does_not_accept_html { be_false }
        }

        when whitespace_precedes_the_semicolon_of_a_parameter {
            let accept = "text/html ;charset=utf-8";
            to accepts_html { be_true }
        }

        when a_parameter_has_no_value {
            let accept = "text/html;a=";
            to does_not_accept_html { be_false }
        }

        when the_first_weight_keeps_html_and_a_later_one_refuses_it {
            let accept = "text/html;q=1;q=0";
            to accepts_html { be_true }
        }

        when the_first_weight_refuses_html_and_a_later_one_keeps_it {
            let accept = "text/html;q=0;q=1";
            to does_not_accept_html { be_false }
        }

        when a_no_break_space_follows_the_range {
            let accept = "text/html\u{a0}";
            to does_not_accept_html { be_false }
        }
    }
}

/// Where a member stands in the `Accept` of a request.
#[derive(Clone, Copy, Debug)]
enum Place {
    /// Alone on one field line.
    Alone,
    /// Before `application/json` on one field line.
    BeforeAnother,
    /// After `application/json` on one field line.
    AfterAnother,
    /// After an empty member on one field line.
    AfterAnEmptyMember,
    /// After `text/html;q=0` on one field line.
    AfterARefusedHtml,
    /// On a field line after the field line `application/json`.
    OnALineAfterAnother,
    /// On a field line before the field line `application/json`.
    OnALineBeforeAnother,
    /// After the given member on one field line.
    After(&'static str),
    /// On a field line after the given field line.
    OnALineAfter(&'static str),
}

const PLACES: &[Place] = &[
    Place::Alone,
    Place::BeforeAnother,
    Place::AfterAnother,
    Place::AfterAnEmptyMember,
    Place::AfterARefusedHtml,
    Place::OnALineAfterAnother,
    Place::OnALineBeforeAnother,
];

impl Place {
    /// The field lines of an `Accept` that holds `member` at this place.
    fn lines(self, member: &str) -> Vec<String> {
        match self {
            Self::Alone => vec![member.to_owned()],
            Self::BeforeAnother => vec![format!("{member}, application/json")],
            Self::AfterAnother => vec![format!("application/json, {member}")],
            Self::AfterAnEmptyMember => vec![format!(",{member}")],
            Self::AfterARefusedHtml => vec![format!("text/html;q=0, {member}")],
            Self::OnALineAfterAnother => vec!["application/json".to_owned(), member.to_owned()],
            Self::OnALineBeforeAnother => vec![member.to_owned(), "application/json".to_owned()],
            Self::After(other) => vec![format!("{other}, {member}")],
            Self::OnALineAfter(line) => vec![line.to_owned(), member.to_owned()],
        }
    }
}

/// The status that [`redirect`], called outside a page, writes to the
/// [`ResponseOptions`] of a request with the `Accept` field lines `lines`,
/// and whether it writes [`REDIRECT_HEADER`] there.
fn redirected(lines: &[String]) -> (Option<StatusCode>, bool) {
    let _scope = crate::RequestScope::new();
    let mut request = ntex::web::test::TestRequest::with_uri("/");
    for line in lines {
        request = request.header(header::ACCEPT, HeaderValue::from_str(line).unwrap());
    }
    let request = request.to_http_request();
    let options = ResponseOptions::default();
    leptos::prelude::Owner::new().with(|| {
        provide_context(Request::new(&request));
        provide_context(options.clone());
        redirect("/target");
    });
    let parts = options
        .snapshot()
        .expect("redirect leaves the options open");
    (
        parts.status,
        parts
            .headers
            .contains_key(HeaderName::from_static(REDIRECT_HEADER)),
    )
}

/// The distinct outcomes of [`redirected`] over the requests whose `Accept`
/// holds one of `members`, a media range and its parameters, with one of
/// `weights` after its parameters or before them, at one of `places`, in the
/// order of their first request, and the number of requests.
fn redirected_over(
    members: &[(&str, &str)],
    weights: &[&str],
    places: &[Place],
) -> (Vec<(Option<StatusCode>, bool)>, usize) {
    let mut outcomes = Vec::new();
    let mut requests = 0;
    for (range, parameters) in members {
        for weight in weights {
            for member in [
                format!("{range}{parameters}{weight}"),
                format!("{range}{weight}{parameters}"),
            ] {
                for place in places {
                    let outcome = redirected(&place.lines(&member));
                    if !outcomes.contains(&outcome) {
                        outcomes.push(outcome);
                    }
                    requests += 1;
                }
            }
        }
    }
    (outcomes, requests)
}

/// Members whose media range is `text/html`, with parameters of the grammar
/// of RFC 9110 §5.6.6 that hold no quote.
const HTML_MEMBERS_WITHOUT_A_QUOTE: &[(&str, &str)] = &[
    ("text/html", ""),
    ("TEXT/Html", ""),
    ("text/html", ";charset=utf-8"),
    ("text/html ", "; charset=utf-8"),
    ("text/html", ";\tlevel=1"),
    ("text/html", ";;"),
];

/// Members whose media range is `text/html`, with parameters of the grammar
/// of RFC 9110 §5.6.6 among which is a quoted string.
const HTML_MEMBERS_WITH_A_QUOTED_STRING: &[(&str, &str)] = &[
    ("text/html", ";profile=\"a,b\""),
    ("text/html", ";profile=\"a;b\""),
    ("text/html", ";profile=\"a,b;c\""),
    ("text/html", ";profile=\"a=b\""),
    ("text/html", ";profile=\"a\\\",b\""),
    ("text/html", ";profile=\"a\\\\\""),
    ("text/html", ";a=\"\""),
];

/// Members outside the grammar of `Accept` with a quote that does not open
/// a quoted string closed in the member.
const MEMBERS_WITH_A_STRAY_QUOTE: [&str; 8] = [
    "application/json\"",
    "\"",
    "application/json;a=\"x",
    "application/json=\"x",
    "application/json;a b=\"x",
    "application/json;a=\"x\"y\"",
    "text/html\"",
    "text/html;q=0;p=\"x",
];

/// Weights that do not refuse a member: none, nonzero ones, and ones outside
/// the `qvalue` production.
const WEIGHTS_THAT_KEEP: &[&str] = &["", ";q=1", ";q=0.001", ";q=abc", ";q=2"];

/// Weights of zero.
const WEIGHTS_THAT_REFUSE: &[&str] = &[";q=0", ";q=0.000", ";Q=0"];

lets_expect! {
    expect(redirected_over(members, weights, places)) as the_redirect_by_the_members_of_accept {
        let members = &[HTML_MEMBERS_WITHOUT_A_QUOTE, HTML_MEMBERS_WITH_A_QUOTED_STRING].concat();
        let weights = WEIGHTS_THAT_KEEP;
        let places = PLACES;

        to sets_302_for_each_of_the_910_requests {
            equal((vec![(Some(StatusCode::FOUND), false)], 910))
        }

        when the_weight_is_zero {
            let weights = WEIGHTS_THAT_REFUSE;
            to writes_serverfnredirect_for_each_of_the_546_requests {
                equal((vec![(None, true)], 546))
            }
        }

        when a_member_with_a_stray_quote_precedes_it_on_its_field_line {
            let members = HTML_MEMBERS_WITHOUT_A_QUOTE;
            let places = &MEMBERS_WITH_A_STRAY_QUOTE.map(Place::After);
            to sets_302_for_each_of_the_480_requests {
                equal((vec![(Some(StatusCode::FOUND), false)], 480))
            }
        }

        when a_member_with_a_stray_quote_is_on_the_field_line_before {
            let places = &MEMBERS_WITH_A_STRAY_QUOTE.map(Place::OnALineAfter);
            to sets_302_for_each_of_the_1040_requests {
                equal((vec![(Some(StatusCode::FOUND), false)], 1040))
            }
        }

        when the_member_is_not_text_html {
            let members: &[(&str, &str)] = &[
                ("text/html+json", ""),
                ("text/html+xml", ""),
                ("text/html+x", ""),
                ("text/html+", ""),
                ("text/htmlx", ""),
                ("xtext/html", ""),
                ("text/*", ""),
                ("*/*", ""),
                ("text/plain", ""),
                ("application/xhtml+xml", ""),
                ("application/json", ";profile=\"text/html\""),
                ("application/json", ";profile=\",text/html,\""),
                ("text/html", ";charset"),
                ("text/html", ";=x"),
                ("text/html", ";a="),
                ("text/html", ";a=b c"),
                ("text/html x", ""),
            ];
            to writes_serverfnredirect_for_each_of_the_1190_requests {
                equal((vec![(None, true)], 1190))
            }

            when the_weight_is_zero {
                let weights = WEIGHTS_THAT_REFUSE;
                to writes_serverfnredirect_for_each_of_the_714_requests {
                    equal((vec![(None, true)], 714))
                }
            }
        }
    }
}

/// The context in which [`redirect`] runs.
#[derive(Clone, Copy, Debug)]
enum Redirecting {
    /// A [`Request`] and a [`ResponseOptions`].
    WithBoth,
    /// A [`ResponseOptions`] and no [`Request`].
    WithoutTheRequest,
    /// A [`Request`] whose request scope is closed and a
    /// [`ResponseOptions`].
    WithAClosedRequest,
}

/// The members of the `Vary` lines of the [`ResponseOptions`] of a request
/// with an `Accept` field line `accept`, if any, once [`redirect`] ran with
/// `path` `calls` times in the context of `redirecting`, in their order.
fn vary_after_redirect(
    redirecting: Redirecting,
    accept: Option<&'static [u8]>,
    path: &'static str,
    calls: usize,
) -> Vec<String> {
    let scope = crate::RequestScope::new();
    let mut request = ntex::web::test::TestRequest::with_uri("/");
    if let Some(accept) = accept {
        request = request.header(header::ACCEPT, HeaderValue::from_bytes(accept).unwrap());
    }
    let request = request.to_http_request();
    let options = ResponseOptions::default();
    leptos::prelude::Owner::new().with(|| {
        match redirecting {
            Redirecting::WithBoth | Redirecting::WithAClosedRequest => {
                provide_context(Request::new(&request));
            }
            Redirecting::WithoutTheRequest => {}
        }
        provide_context(options.clone());
        let _open = match redirecting {
            Redirecting::WithAClosedRequest => {
                drop(scope);
                None
            }
            Redirecting::WithBoth | Redirecting::WithoutTheRequest => Some(scope),
        };
        for _ in 0..calls {
            redirect(path);
        }
    });
    let parts = options
        .snapshot()
        .expect("redirect leaves the options open");
    crate::tests::support::http::field_members(&parts.headers, header::VARY)
}

lets_expect! {
    expect(vary_after_redirect(redirecting, accept, path, calls)) as the_vary_after_a_redirect {
        let redirecting = Redirecting::WithBoth;
        let accept: Option<&'static [u8]> = Some(b"text/html");
        let path = "/target";
        let calls = 1;

        to names_accept { equal(vec!["Accept".to_owned()]) }

        when the_client_does_not_accept_html {
            let accept: Option<&'static [u8]> = Some(b"application/json");
            to names_accept { equal(vec!["Accept".to_owned()]) }
        }

        when the_request_has_no_accept {
            let accept: Option<&'static [u8]> = None;
            to names_accept { equal(vec!["Accept".to_owned()]) }
        }

        when the_accept_is_not_utf8 {
            let accept: Option<&'static [u8]> = Some(&[0xFF, 0xFE]);
            to names_accept { equal(vec!["Accept".to_owned()]) }
        }

        when it_runs_twice {
            let calls = 2;
            to names_accept_once { equal(vec!["Accept".to_owned()]) }
            when the_client_does_not_accept_html {
                let accept: Option<&'static [u8]> = Some(b"application/json");
                to names_accept_once { equal(vec!["Accept".to_owned()]) }
            }
        }

        when the_path_is_not_a_header_value {
            let path = "/target\nx";
            to names_no_field { equal(Vec::<String>::new()) }
        }

        when the_request_scope_is_closed {
            let redirecting = Redirecting::WithAClosedRequest;
            to names_no_field { equal(Vec::<String>::new()) }
        }

        when the_context_has_no_request {
            let redirecting = Redirecting::WithoutTheRequest;
            to names_no_field { equal(Vec::<String>::new()) }
        }
    }
}
