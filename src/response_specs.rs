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
