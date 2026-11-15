use super::*;
use lets_expect::lets_expect;

/// What happens to the file between the read of its representation and the
/// response.
#[derive(Clone, Copy)]
enum Change {
    /// Nothing.
    None,
    /// `ghij` is written at its end through a second handle.
    Grows,
    /// It is cut to its first two bytes through a second handle.
    Shrinks,
}

/// What [`file_response`] gives for a GET with `Range: range` to a file of
/// the six bytes `abcdef`, whose [`Representation`] is read before `change`:
/// the status of the response, or the refusal.
fn ranged_after(change: Change, range: &'static str) -> Result<u16, FileRefusal> {
    use std::io::Write as _;
    let root = crate::tests::support::root::TempRoot::new("ranged_after");
    let path = root.join("file.txt");
    std::fs::write(&path, "abcdef").unwrap();
    let representation = Representation::of_file(
        crate::fs_boundary::Opened::of(std::fs::File::open(&path).unwrap()),
        &path,
        Coding::Identity,
    )
    .unwrap();
    let second = std::fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap();
    match change {
        Change::None => {}
        Change::Grows => (&second).write_all(b"ghij").unwrap(),
        Change::Shrinks => second.set_len(2).unwrap(),
    }
    let request = ntex::web::test::TestRequest::default()
        .header(header::RANGE, range)
        .to_http_request();
    file_response(representation, &request, StatusCode::OK)
        .map(|served| served.into_response().status().as_u16())
}

/// [`FileRefusal::RangeNotSatisfiable`] for a representation of `size` bytes.
fn unsatisfiable(size: u64) -> FileRefusal {
    FileRefusal::RangeNotSatisfiable { size }
}

lets_expect! {
    expect(ranged_after(change, range)) as the_range_of_a_representation {
        let change = Change::None;
        let range = "bytes=0-1";

        to is_served_as_a_part { equal(Ok(206)) }

        when the_range_starts_at_the_end_of_the_file {
            let range = "bytes=6-";
            to is_refused_with_the_length_of_the_representation {
                equal(Err(unsatisfiable(6)))
            }
        }

        when the_file_grows_after_its_representation_is_read {
            let change = Change::Grows;

            to is_served_as_a_part { equal(Ok(206)) }

            when the_range_starts_at_the_end_of_the_representation {
                let range = "bytes=6-";
                to is_refused_with_the_length_of_the_representation {
                    equal(Err(unsatisfiable(6)))
                }
            }
        }

        when the_file_shrinks_after_its_representation_is_read {
            let change = Change::Shrinks;

            to is_served_as_a_part { equal(Ok(206)) }

            when the_range_starts_past_the_end_of_the_file {
                let range = "bytes=4-5";
                to is_served_as_a_part_of_the_representation { equal(Ok(206)) }
            }
        }
    }
}

/// What `accepted_encodings` reads in a request with the one
/// `Accept-Encoding` line `accept_encoding`.
fn encodings_of(accept_encoding: &str) -> AcceptedEncodings {
    let req = ntex::web::test::TestRequest::default()
        .header(header::ACCEPT_ENCODING, accept_encoding)
        .to_http_request();
    accepted_encodings(&req)
}

/// Each of `accept_encodings` with the names of the precompressed variants
/// of [`precompressed_preference`] for a request with that one
/// `Accept-Encoding` line.
fn preference_of_each(accept_encodings: &[&'static str]) -> Vec<(&'static str, Vec<&'static str>)> {
    accept_encodings
        .iter()
        .map(|&accept_encoding| {
            let names = precompressed_preference(encodings_of(accept_encoding))
                .into_iter()
                .map(|(variant, _)| variant.header_value())
                .collect();
            (accept_encoding, names)
        })
        .collect()
}

/// Each of `accept_encodings` with whether `accepted_encodings` accepts
/// `identity` for a request with that one `Accept-Encoding` line.
fn identity_acceptance_of_each(accept_encodings: &[&'static str]) -> Vec<(&'static str, bool)> {
    accept_encodings
        .iter()
        .map(|&accept_encoding| (accept_encoding, encodings_of(accept_encoding).identity))
        .collect()
}

lets_expect! {
    expect(preference_of_each(accept_encodings)) as the_preference_by_the_weight_of_brotli {
        let accept_encodings: &[&'static str] = &[
            "br;q=0, gzip;q=0.9",
            "br;q=0., gzip;q=0.9",
            "br;q=0.0, gzip;q=0.9",
            "br;q=0.000, gzip;q=0.9",
        ];

        to refuses_brotli_at_a_weight_of_zero {
            equal(vec![
                ("br;q=0, gzip;q=0.9", vec!["gzip"]),
                ("br;q=0., gzip;q=0.9", vec!["gzip"]),
                ("br;q=0.0, gzip;q=0.9", vec!["gzip"]),
                ("br;q=0.000, gzip;q=0.9", vec!["gzip"]),
            ])
        }

        when the_weight_of_brotli_is_outside_the_qvalue_grammar {
            let accept_encodings: &[&'static str] = &[
                "br;q=-0, gzip;q=0.9",
                "br;q=+0, gzip;q=0.9",
                "br;q=+0.5, gzip;q=0.9",
                "br;q=0e9, gzip;q=0.9",
                "br;q=5e-1, gzip;q=0.9",
                "br;q=.0, gzip;q=0.9",
                "br;q=00.5, gzip;q=0.9",
                "br;q=0.0000, gzip;q=0.9",
                "br;q=0.0001, gzip;q=0.9",
                "br;q=0.5000, gzip;q=0.9",
                "br;q=2, gzip;q=0.9",
                "br;q=nan, gzip;q=0.9",
                "br;q=abc, gzip;q=0.9",
                "br;q=\"0\", gzip;q=0.9",
            ];
            to weighs_brotli_as_without_a_weight {
                equal(vec![
                    ("br;q=-0, gzip;q=0.9", vec!["br", "gzip"]),
                    ("br;q=+0, gzip;q=0.9", vec!["br", "gzip"]),
                    ("br;q=+0.5, gzip;q=0.9", vec!["br", "gzip"]),
                    ("br;q=0e9, gzip;q=0.9", vec!["br", "gzip"]),
                    ("br;q=5e-1, gzip;q=0.9", vec!["br", "gzip"]),
                    ("br;q=.0, gzip;q=0.9", vec!["br", "gzip"]),
                    ("br;q=00.5, gzip;q=0.9", vec!["br", "gzip"]),
                    ("br;q=0.0000, gzip;q=0.9", vec!["br", "gzip"]),
                    ("br;q=0.0001, gzip;q=0.9", vec!["br", "gzip"]),
                    ("br;q=0.5000, gzip;q=0.9", vec!["br", "gzip"]),
                    ("br;q=2, gzip;q=0.9", vec!["br", "gzip"]),
                    ("br;q=nan, gzip;q=0.9", vec!["br", "gzip"]),
                    ("br;q=abc, gzip;q=0.9", vec!["br", "gzip"]),
                    ("br;q=\"0\", gzip;q=0.9", vec!["br", "gzip"]),
                ])
            }
        }

        when the_weights_differ_in_thousandths {
            let accept_encodings: &[&'static str] = &[
                "br;q=0.001, gzip;q=0.002",
                "br;q=0.05, gzip;q=0.5",
                "gzip;q=0.5, br;q=0.500",
            ];
            to orders_by_the_thousandths_and_ties_equal_weights_to_brotli {
                equal(vec![
                    ("br;q=0.001, gzip;q=0.002", vec!["gzip", "br"]),
                    ("br;q=0.05, gzip;q=0.5", vec!["gzip", "br"]),
                    ("gzip;q=0.5, br;q=0.500", vec!["br", "gzip"]),
                ])
            }
        }
    }

    expect(preference_of_each(accept_encodings)) as the_preference_by_the_weight_of_gzip {
        let accept_encodings: &[&'static str] = &["gzip;q=0, br;q=0.9", "gzip;q=0.000, br;q=0.9"];

        to refuses_gzip_at_a_weight_of_zero {
            equal(vec![
                ("gzip;q=0, br;q=0.9", vec!["br"]),
                ("gzip;q=0.000, br;q=0.9", vec!["br"]),
            ])
        }

        when the_weight_of_gzip_is_outside_the_qvalue_grammar {
            let accept_encodings: &[&'static str] = &[
                "gzip;q=-0, br;q=0.9",
                "gzip;q=+0, br;q=0.9",
                "gzip;q=0e9, br;q=0.9",
                "gzip;q=.0, br;q=0.9",
                "gzip;q=0.0000, br;q=0.9",
            ];
            to weighs_gzip_as_without_a_weight {
                equal(vec![
                    ("gzip;q=-0, br;q=0.9", vec!["gzip", "br"]),
                    ("gzip;q=+0, br;q=0.9", vec!["gzip", "br"]),
                    ("gzip;q=0e9, br;q=0.9", vec!["gzip", "br"]),
                    ("gzip;q=.0, br;q=0.9", vec!["gzip", "br"]),
                    ("gzip;q=0.0000, br;q=0.9", vec!["gzip", "br"]),
                ])
            }
        }
    }

    expect(preference_of_each(accept_encodings)) as the_preference_by_the_weight_of_the_wildcard {
        let accept_encodings: &[&'static str] = &["*;q=0.", "*;q=0.000"];

        to refuses_both_at_a_weight_of_zero {
            equal(vec![("*;q=0.", Vec::<&str>::new()), ("*;q=0.000", Vec::<&str>::new())])
        }

        when the_weight_of_the_wildcard_is_outside_the_qvalue_grammar {
            let accept_encodings: &[&'static str] =
                &["*;q=-0", "*;q=+0", "*;q=0e9", "*;q=.0", "*;q=0.0000"];
            to accepts_both_as_without_a_weight {
                equal(vec![
                    ("*;q=-0", vec!["br", "gzip"]),
                    ("*;q=+0", vec!["br", "gzip"]),
                    ("*;q=0e9", vec!["br", "gzip"]),
                    ("*;q=.0", vec!["br", "gzip"]),
                    ("*;q=0.0000", vec!["br", "gzip"]),
                ])
            }
        }
    }

    expect(identity_acceptance_of_each(accept_encodings)) as the_identity_acceptance_by_its_weight {
        let accept_encodings: &[&'static str] = &[
            "identity;q=0.",
            "identity;q=0.000",
            "*;q=0.",
            "*;q=0.000",
        ];

        to refuses_identity_at_a_weight_of_zero {
            equal(vec![
                ("identity;q=0.", false),
                ("identity;q=0.000", false),
                ("*;q=0.", false),
                ("*;q=0.000", false),
            ])
        }

        when the_weight_is_outside_the_qvalue_grammar {
            let accept_encodings: &[&'static str] = &[
                "identity;q=-0",
                "identity;q=+0",
                "identity;q=0e9",
                "identity;q=.0",
                "identity;q=0.0000",
                "*;q=-0",
                "*;q=+0",
                "*;q=0e9",
                "*;q=.0",
                "*;q=0.0000",
            ];
            to accepts_identity_as_without_a_weight {
                equal(vec![
                    ("identity;q=-0", true),
                    ("identity;q=+0", true),
                    ("identity;q=0e9", true),
                    ("identity;q=.0", true),
                    ("identity;q=0.0000", true),
                    ("*;q=-0", true),
                    ("*;q=+0", true),
                    ("*;q=0e9", true),
                    ("*;q=.0", true),
                    ("*;q=0.0000", true),
                ])
            }
        }
    }

    expect(preference_of_each(accept_encodings)) as the_preference_by_a_q_with_whitespace_at_its_equals_sign {
        let accept_encodings: &[&'static str] =
            &["br;q =0, gzip;q=0.9", "gzip;q =0, br;q=0.9", "*;q =0"];

        to reads_no_weight_where_whitespace_precedes_the_equals_sign {
            equal(vec![
                ("br;q =0, gzip;q=0.9", vec!["br", "gzip"]),
                ("gzip;q =0, br;q=0.9", vec!["gzip", "br"]),
                ("*;q =0", vec!["br", "gzip"]),
            ])
        }

        when whitespace_follows_the_equals_sign {
            let accept_encodings: &[&'static str] =
                &["br;q= 0, gzip;q=0.9", "gzip;q= 0, br;q=0.9", "*;q= 0"];
            to reads_no_weight {
                equal(vec![
                    ("br;q= 0, gzip;q=0.9", vec!["br", "gzip"]),
                    ("gzip;q= 0, br;q=0.9", vec!["gzip", "br"]),
                    ("*;q= 0", vec!["br", "gzip"]),
                ])
            }
        }
    }

    expect(identity_acceptance_of_each(accept_encodings)) as the_identity_acceptance_by_a_q_with_whitespace_at_its_equals_sign {
        let accept_encodings: &[&'static str] = &["identity;q =0", "*;q =0"];

        to reads_no_weight_where_whitespace_precedes_the_equals_sign {
            equal(vec![("identity;q =0", true), ("*;q =0", true)])
        }

        when whitespace_follows_the_equals_sign {
            let accept_encodings: &[&'static str] = &["identity;q= 0", "*;q= 0"];
            to reads_no_weight {
                equal(vec![("identity;q= 0", true), ("*;q= 0", true)])
            }
        }
    }
}
