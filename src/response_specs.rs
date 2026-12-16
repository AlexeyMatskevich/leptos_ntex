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
        }
    }
}

/// Where a member stands in the `Accept` of a request.
#[derive(Clone, Debug)]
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
    After(String),
    /// Before the given member on one field line.
    Before(String),
    /// On a field line after the given field line.
    OnALineAfter(String),
    /// On a field line before the given field line.
    OnALineBefore(String),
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
    fn lines(&self, member: &str) -> Vec<String> {
        match self {
            Self::Alone => vec![member.to_owned()],
            Self::BeforeAnother => vec![format!("{member}, application/json")],
            Self::AfterAnother => vec![format!("application/json, {member}")],
            Self::AfterAnEmptyMember => vec![format!(",{member}")],
            Self::AfterARefusedHtml => vec![format!("text/html;q=0, {member}")],
            Self::OnALineAfterAnother => vec!["application/json".to_owned(), member.to_owned()],
            Self::OnALineBeforeAnother => vec![member.to_owned(), "application/json".to_owned()],
            Self::After(other) => vec![format!("{other}, {member}")],
            Self::Before(other) => vec![format!("{member}, {other}")],
            Self::OnALineAfter(other) => vec![other.clone(), member.to_owned()],
            Self::OnALineBefore(other) => vec![member.to_owned(), other.clone()],
        }
    }
}

/// The four places next to each of `members`, a media range and its
/// parameters: before and after it on its field line, and on a field line
/// before and after its own.
fn neighbours(members: &[(&str, &str)]) -> Vec<Place> {
    members
        .iter()
        .flat_map(|(range, parameters)| {
            let other = format!("{range}{parameters}");
            [
                Place::After(other.clone()),
                Place::Before(other.clone()),
                Place::OnALineAfter(other.clone()),
                Place::OnALineBefore(other),
            ]
        })
        .collect()
}

/// What [`redirect`], called outside a page, writes to the
/// [`ResponseOptions`] of a request.
#[derive(Debug, PartialEq)]
struct Redirected {
    /// The status that it writes.
    status: Option<StatusCode>,
    /// Whether it writes [`REDIRECT_HEADER`].
    serverfnredirect: bool,
}

/// What [`redirect`], called outside a page, writes to the
/// [`ResponseOptions`] of a request with the `Accept` field lines `lines`.
fn redirected(lines: &[String]) -> Redirected {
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
    Redirected {
        status: parts.status,
        serverfnredirect: parts
            .headers
            .contains_key(HeaderName::from_static(REDIRECT_HEADER)),
    }
}

/// The outcomes of [`redirected`] over a set of requests.
#[derive(Debug, PartialEq)]
struct Outcomes {
    /// The distinct outcomes, in the order of their first request.
    distinct: Vec<Redirected>,
    /// The number of requests.
    requests: usize,
}

/// The [`Outcomes`] of [`redirected`] over the requests whose `Accept`
/// holds one of `members`, a media range and its parameters, with one of
/// `weights` after its parameters or before them, at one of `places`.
fn redirected_over(members: &[(&str, &str)], weights: &[&str], places: &[Place]) -> Outcomes {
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
    Outcomes {
        distinct: outcomes,
        requests,
    }
}

/// Texts without a comma that name HTML with each of the weights that keep.
const MEMBERS_THAT_NAME_HTML: &[(&str, &str)] = &[
    ("text/html", ""),
    ("TEXT/Html", ""),
    ("text/html", ";charset=utf-8"),
    ("text/html", "; charset=utf-8"),
    ("text/html", ";level=1"),
    ("text/html", ";profile=\"a;b\""),
    ("text/html", ";profile=\"a=b\""),
    ("text/html+json", ""),
    ("text/html+xml", ""),
    ("text/html+", ""),
];

/// Texts without a comma that do not name HTML whatever weight they carry.
const MEMBERS_THAT_DO_NOT_NAME_HTML: &[(&str, &str)] = &[
    ("text/htmlx", ""),
    ("xtext/html", ""),
    ("text/*", ""),
    ("*/*", ""),
    ("text/plain", ""),
    ("application/html", ""),
    ("application/xhtml+xml", ""),
    ("application/json", ""),
    ("application/json", ";profile=\"text/html\""),
    ("text/html ", ";charset=utf-8"),
    ("text/html", ";\tlevel=1"),
    ("text/html", ";;"),
    ("text/html", ";charset"),
    ("text/html", ";=x"),
    ("text/html", ";a=b c"),
    ("text/html x", ""),
    ("text/html", ";profile=\"a"),
    ("b\"", ""),
    ("text/html", ";profile=\"a\\\"b\""),
    ("text/html", ";a=\"\""),
    ("text/html\"", ""),
    ("\"", ""),
    ("application/json\";p=\"x", ""),
    ("y\"", ""),
    ("", ""),
];

/// Weights that do not refuse a member: none, nonzero ones, ones outside the
/// `qvalue` production, and a nonzero first weight before a zero one.
const WEIGHTS_THAT_KEEP: &[&str] = &["", ";q=1", ";q=0.001", ";q=abc", ";q=2", ";q=1;q=0"];

/// Weights of zero, and a zero first weight before a nonzero one.
const WEIGHTS_THAT_REFUSE: &[&str] = &[";q=0", ";q=0.000", ";Q=0", ";q=\"0\"", ";q=0;q=1"];

// Outside a page, `redirect` sets `302` for a client whose `Accept` has,
// between its commas and over its field lines, a member that names HTML.
lets_expect! {
    expect(redirected_over(members, weights, places)) as the_redirect_by_the_members_of_accept {
        let members = MEMBERS_THAT_NAME_HTML;
        let weights = WEIGHTS_THAT_KEEP;
        let places = PLACES;

        to sets_302_for_each_of_the_840_requests {
            equal(Outcomes { distinct: vec![Redirected { status: Some(StatusCode::FOUND), serverfnredirect: false }], requests: 840 })
        }

        when the_weight_is_zero {
            let weights = WEIGHTS_THAT_REFUSE;
            to writes_serverfnredirect_for_each_of_the_700_requests {
                equal(Outcomes { distinct: vec![Redirected { status: None, serverfnredirect: true }], requests: 700 })
            }
        }

        when a_member_that_does_not_name_html_is_next_to_it {
            let weights: &[&str] = &["", ";q=1"];
            let places = &neighbours(MEMBERS_THAT_DO_NOT_NAME_HTML);
            to sets_302_for_each_of_the_4000_requests {
                equal(Outcomes { distinct: vec![Redirected { status: Some(StatusCode::FOUND), serverfnredirect: false }], requests: 4000 })
            }
        }

        when the_member_does_not_name_html {
            let members = MEMBERS_THAT_DO_NOT_NAME_HTML;
            to writes_serverfnredirect_for_each_of_the_2100_requests {
                equal(Outcomes { distinct: vec![Redirected { status: None, serverfnredirect: true }], requests: 2100 })
            }

            when the_weight_is_zero {
                let weights = WEIGHTS_THAT_REFUSE;
                to writes_serverfnredirect_for_each_of_the_1750_requests {
                    equal(Outcomes { distinct: vec![Redirected { status: None, serverfnredirect: true }], requests: 1750 })
                }
            }

            when another_such_member_is_next_to_it {
                let weights: &[&str] = &["", ";q=1"];
                let places = &neighbours(MEMBERS_THAT_DO_NOT_NAME_HTML);
                to writes_serverfnredirect_for_each_of_the_10000_requests {
                    equal(Outcomes { distinct: vec![Redirected { status: None, serverfnredirect: true }], requests: 10000 })
                }
            }
        }
    }

    expect(redirected(&[accept.to_owned()])) as the_redirect_by_an_accept_with_a_quote_or_a_suffix {
        let accept = "text/html; profile=\"a,b\"";

        to writes_serverfnredirect_for_a_comma_inside_a_quoted_string { equal(Redirected { status: None, serverfnredirect: true }) }

        when the_subtype_has_a_suffix {
            let accept = "text/html+json";
            to sets_302 { equal(Redirected { status: Some(StatusCode::FOUND), serverfnredirect: false }) }
        }

        when html_stands_between_two_members_with_a_stray_quote {
            let accept = "application/json\";p=\"x, TEXT/HTML, y\"";
            to sets_302 { equal(Redirected { status: Some(StatusCode::FOUND), serverfnredirect: false }) }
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
