use super::*;
use lets_expect::lets_expect;

/// What [`safe_subpath`] resolves `path` to, relative to a canonical site
/// root that holds the directory `subdir` with the file `page.txt`. `path` is
/// one that [`crate::path::AssetPath`] accepts.
fn resolved_under_root(path: &str) -> Option<PathBuf> {
    let root = crate::tests::temp_site_root("safe_subpath");
    std::fs::create_dir_all(root.join("subdir")).unwrap();
    std::fs::write(root.join("subdir/page.txt"), "page").unwrap();
    let canon_root = root.canonicalize().unwrap();
    let asset = crate::path::AssetPath::parse(path, 0).expect("an accepted path");
    safe_subpath(&canon_root, &asset)
        .map(|target| target.strip_prefix(&canon_root).unwrap().to_path_buf())
}

lets_expect! {
    expect(resolved_under_root(path)) as the_resolved_served_file {
        let path = "/subdir/page.txt";

        to resolves_the_regular_file { equal(Some(PathBuf::from("subdir/page.txt"))) }

        when the_target_is_a_directory {
            let path = "/subdir";
            to resolves_nothing { equal(None) }
        }

        when the_target_does_not_exist {
            let path = "/subdir/missing.txt";
            to resolves_nothing { equal(None) }
        }
    }
}

/// What [`file_response`] gives for a GET with `Range: range` to a file of
/// the six bytes `abcdef`, opened as a [`NamedFile`](ntex_files::NamedFile)
/// before `appended` is written at its end through a second handle: the
/// status of the response, or the refusal.
fn ranged_after_appending(appended: &'static str, range: &'static str) -> Result<u16, FileRefusal> {
    use std::io::Write as _;
    let root = crate::tests::temp_site_root("ranged_after_appending");
    let path = root.join("file.txt");
    std::fs::write(&path, "abcdef").unwrap();
    let file =
        ntex_files::NamedFile::from_file(std::fs::File::open(&path).unwrap(), &path).unwrap();
    std::fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all(appended.as_bytes())
        .unwrap();
    let request = ntex::web::test::TestRequest::default()
        .header(header::RANGE, range)
        .to_http_request();
    file_response(file, &request, StatusCode::OK, Coding::Identity)
        .map(|served| served.into_response().status().as_u16())
}

/// [`FileRefusal::RangeNotSatisfiable`] for a file of `size` bytes.
fn unsatisfiable(size: u64) -> FileRefusal {
    FileRefusal::RangeNotSatisfiable { size }
}

lets_expect! {
    expect(ranged_after_appending(appended, range)) as the_range_of_an_opened_file {
        let appended = "";
        let range = "bytes=0-1";

        to is_served_as_a_part { equal(Ok(206)) }

        when the_range_starts_at_the_end_of_the_file {
            let range = "bytes=6-";
            to is_refused_with_the_size_of_the_file {
                equal(Err(unsatisfiable(6)))
            }
        }

        when the_file_grows_after_it_is_opened {
            let appended = "ghij";

            to is_served_as_a_part { equal(Ok(206)) }

            when the_range_starts_at_the_end_of_the_file_when_it_was_opened {
                let range = "bytes=6-";
                to is_refused_with_the_size_that_the_range_was_selected_in {
                    equal(Err(unsatisfiable(10)))
                }
            }
        }
    }
}

/// What [`evaluated`] gives for an answer of ntex-files with `status` to a
/// request whose method is GET or HEAD when `head_or_get` holds, ranged in
/// a file of `selected_in` bytes when that is set, with `202` as the status
/// of the representation: the evaluation, named, with the status of its
/// response, or the refusal.
fn evaluation_of(
    status: u16,
    head_or_get: bool,
    selected_in: Option<u64>,
) -> Result<(&'static str, u16), FileRefusal> {
    let response = HttpResponse::build(StatusCode::from_u16(status).unwrap()).finish();
    evaluated(response, StatusCode::ACCEPTED, head_or_get, selected_in).map(|evaluation| {
        match evaluation {
            Evaluation::Representation(response) => ("representation", response.status().as_u16()),
            Evaluation::NotModified(response) => ("not modified", response.status().as_u16()),
            Evaluation::Redirection(status) => ("redirection", status.as_u16()),
        }
    })
}

lets_expect! {
    expect(evaluation_of(status, head_or_get, selected_in)) as the_evaluation_of_an_answer_of_ntex_files {
        let head_or_get = true;
        let selected_in = None;

        when the_answer_is_a_200 {
            let status = 200;
            to is_the_representation_with_the_base_status { equal(Ok(("representation", 202))) }
        }

        when the_answer_is_a_206 {
            let status = 206;
            let selected_in = Some(10);
            to is_the_representation_with_its_status { equal(Ok(("representation", 206))) }
        }

        when the_answer_is_a_304 {
            let status = 304;
            to is_not_modified { equal(Ok(("not modified", 304))) }

            when the_method_is_neither_get_nor_head {
                let head_or_get = false;
                to is_a_failed_precondition { equal(Err(FileRefusal::PreconditionFailed)) }
            }
        }

        when the_answer_is_a_412 {
            let status = 412;
            to is_a_failed_precondition { equal(Err(FileRefusal::PreconditionFailed)) }
        }

        when the_answer_is_a_416 {
            let status = 416;
            let selected_in = Some(10);
            to is_an_unsatisfied_range_in_the_size_that_the_range_was_selected_in {
                equal(Err(unsatisfiable(10)))
            }

            when the_request_has_no_range {
                let selected_in = None;
                to is_an_unreadable_file { equal(Err(FileRefusal::Unreadable)) }
            }
        }

        when the_answer_is_a_400 {
            let status = 400;
            let selected_in = Some(10);
            to is_a_malformed_request { equal(Err(FileRefusal::MalformedRequest)) }
        }

        when the_answer_is_a_500 {
            let status = 500;
            to is_an_unreadable_file { equal(Err(FileRefusal::Unreadable)) }
        }
    }
}
