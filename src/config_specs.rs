use super::Qvalue;
use lets_expect::lets_expect;

/// Each of `spellings` with the weight that [`Qvalue::parse`] reads in it.
fn weights_of_each(spellings: &[&'static str]) -> Vec<(&'static str, Option<Qvalue>)> {
    spellings
        .iter()
        .map(|&spelling| (spelling, Qvalue::parse(spelling)))
        .collect()
}

lets_expect! {
    expect(weights_of_each(spellings)) as the_weight_of_a_spelling {
        let spellings: &[&'static str] = &[
            "0", "0.", "0.0", "0.00", "0.000", "0.001", "0.05", "0.5", "0.999", "1", "1.", "1.0",
            "1.00", "1.000",
        ];

        to reads_the_thousandths_of_a_qvalue {
            equal(vec![
                ("0", Some(Qvalue(0))),
                ("0.", Some(Qvalue(0))),
                ("0.0", Some(Qvalue(0))),
                ("0.00", Some(Qvalue(0))),
                ("0.000", Some(Qvalue(0))),
                ("0.001", Some(Qvalue(1))),
                ("0.05", Some(Qvalue(50))),
                ("0.5", Some(Qvalue(500))),
                ("0.999", Some(Qvalue(999))),
                ("1", Some(Qvalue(1000))),
                ("1.", Some(Qvalue(1000))),
                ("1.0", Some(Qvalue(1000))),
                ("1.00", Some(Qvalue(1000))),
                ("1.000", Some(Qvalue(1000))),
            ])
        }

        when the_number_has_a_sign {
            let spellings: &[&'static str] = &["-0", "+0", "+0.5", "-0.5"];
            to reads_no_weight {
                equal(vec![("-0", None), ("+0", None), ("+0.5", None), ("-0.5", None)])
            }
        }

        when the_number_has_an_exponent {
            let spellings: &[&'static str] = &["0e9", "5e-1", "1E0"];
            to reads_no_weight { equal(vec![("0e9", None), ("5e-1", None), ("1E0", None)]) }
        }

        when the_number_has_no_integer_digit {
            let spellings: &[&'static str] = &[".0", ".5"];
            to reads_no_weight { equal(vec![(".0", None), (".5", None)]) }
        }

        when the_number_has_more_than_one_integer_digit {
            let spellings: &[&'static str] = &["00", "00.5", "01"];
            to reads_no_weight { equal(vec![("00", None), ("00.5", None), ("01", None)]) }
        }

        when the_number_has_more_than_three_fraction_digits {
            let spellings: &[&'static str] = &["0.0000", "0.0001", "0.5000", "1.0000"];
            to reads_no_weight {
                equal(vec![("0.0000", None), ("0.0001", None), ("0.5000", None), ("1.0000", None)])
            }
        }

        when the_number_is_above_one {
            let spellings: &[&'static str] = &["1.001", "1.5", "2"];
            to reads_no_weight { equal(vec![("1.001", None), ("1.5", None), ("2", None)]) }
        }

        when the_text_is_a_word {
            let spellings: &[&'static str] = &["nan", "NaN", "inf", "infinity"];
            to reads_no_weight {
                equal(vec![("nan", None), ("NaN", None), ("inf", None), ("infinity", None)])
            }
        }

        when whitespace_surrounds_the_number {
            let spellings: &[&'static str] = &[" 0", "0 ", " 1"];
            to reads_no_weight { equal(vec![(" 0", None), ("0 ", None), (" 1", None)]) }
        }

        when the_number_is_quoted {
            let spellings: &[&'static str] = &["\"0\"", "\"1\""];
            to reads_no_weight { equal(vec![("\"0\"", None), ("\"1\"", None)]) }
        }

        when the_text_is_another_notation {
            let spellings: &[&'static str] = &["0,5", "0x0", "abc", "", "0.5.0"];
            to reads_no_weight {
                equal(vec![("0,5", None), ("0x0", None), ("abc", None), ("", None), ("0.5.0", None)])
            }
        }

        when a_digit_is_not_ascii {
            let spellings: &[&'static str] = &["\u{0660}", "0.\u{0665}"];
            to reads_no_weight { equal(vec![("\u{0660}", None), ("0.\u{0665}", None)]) }
        }
    }
}
