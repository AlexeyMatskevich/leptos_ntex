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
    let root = crate::tests::temp_site_root("ranged_after");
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
