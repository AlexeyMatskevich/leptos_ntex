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
    options
        .snapshot()
        .expect("redirect leaves the options open")
        .headers
        .get_all(header::VARY)
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .map(|member| member.trim().to_owned())
        .collect()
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
