use super::*;
use lets_expect::lets_expect;

/// The names of one character, U+0000 to U+00FF, that [`storable`] refuses,
/// as runs `(first, last, refusal)` of consecutive code points with one
/// refusal.
fn refused_one_character_names(position: usize, directory: bool) -> Vec<(u32, u32, PathRefusal)> {
    let mut runs: Vec<(u32, u32, PathRefusal)> = Vec::new();
    for code in 0x00..=0xFF_u32 {
        let name = char::from_u32(code).unwrap().to_string();
        let Err(refusal) = storable(&name, position, directory) else {
            continue;
        };
        match runs.last_mut() {
            Some((_, last, previous)) if *last + 1 == code && *previous == refusal => *last = code,
            _ => runs.push((code, code, refusal)),
        }
    }
    runs
}

lets_expect! {
    expect(storable(name, position, directory)) as the_storable_component {
        let name = "page";
        let position = 0_usize;
        let directory = false;

        to accepts_the_name { be_ok }

        when the_component_is_a_directory {
            let directory = true;
            to accepts_the_name { be_ok }
        }

        when the_component_is_below_the_first_position {
            let position = 1_usize;
            to accepts_the_name { be_ok }
        }

        when the_name_holds_a_dot_after_its_first_character {
            let name = "page.html";
            to accepts_the_name { be_ok }
        }

        when the_name_holds_text_outside_ascii {
            let name = "résumé 界";
            to accepts_the_name { be_ok }
        }

        when the_name_holds_a_line_separator_that_is_not_a_control_character {
            let name = "a\u{2028}b";
            to accepts_the_name { be_ok }
        }

        when the_name_is_empty {
            let name = "";
            to is_refused_as_empty { equal(Err(PathRefusal::Empty)) }
        }

        when the_name_holds_a_control_character_among_other_characters {
            let name = "a\u{1b}b";
            to is_refused_for_the_character { equal(Err(PathRefusal::ForbiddenCharacter)) }
        }

        when the_name_begins_with_a_dot {
            let name = ".env";
            to is_refused_as_hidden { equal(Err(PathRefusal::Hidden)) }

            when the_component_is_a_directory {
                let directory = true;
                to is_refused_as_hidden { equal(Err(PathRefusal::Hidden)) }
            }
        }

        when the_name_is_well_known {
            let name = ".well-known";
            let directory = true;

            to accepts_the_directory_in_the_first_position { be_ok }

            when the_directory_is_below_the_first_position {
                let position = 1_usize;
                to is_refused_as_hidden { equal(Err(PathRefusal::Hidden)) }
            }

            when the_component_is_the_file {
                let directory = false;
                to is_refused_as_hidden { equal(Err(PathRefusal::Hidden)) }

                when the_file_is_below_the_first_position {
                    let position = 1_usize;
                    to is_refused_as_hidden { equal(Err(PathRefusal::Hidden)) }
                }
            }
        }

        when the_name_is_well_known_in_another_case {
            let name = ".Well-Known";
            let directory = true;
            to is_refused_as_hidden { equal(Err(PathRefusal::Hidden)) }
        }

        when the_name_extends_well_known {
            let name = ".well-known-x";
            let directory = true;
            to is_refused_as_hidden { equal(Err(PathRefusal::Hidden)) }
        }
    }
}

lets_expect! {
    expect(refused_one_character_names(position, directory)) as the_one_character_name {
        let position = 0_usize;
        let directory = false;

        to refuses_controls_separators_and_the_dot {
            equal(vec![
                (0x00, 0x1F, PathRefusal::ForbiddenCharacter),
                (0x2E, 0x2E, PathRefusal::Hidden),
                (0x2F, 0x2F, PathRefusal::ForbiddenCharacter),
                (0x5C, 0x5C, PathRefusal::ForbiddenCharacter),
                (0x7F, 0x9F, PathRefusal::ForbiddenCharacter),
            ])
        }

        when the_component_is_a_directory {
            let directory = true;
            to refuses_controls_separators_and_the_dot {
                equal(vec![
                    (0x00, 0x1F, PathRefusal::ForbiddenCharacter),
                    (0x2E, 0x2E, PathRefusal::Hidden),
                    (0x2F, 0x2F, PathRefusal::ForbiddenCharacter),
                    (0x5C, 0x5C, PathRefusal::ForbiddenCharacter),
                    (0x7F, 0x9F, PathRefusal::ForbiddenCharacter),
                ])
            }
        }

        when the_component_is_below_the_first_position {
            let position = 1_usize;
            to refuses_controls_separators_and_the_dot {
                equal(vec![
                    (0x00, 0x1F, PathRefusal::ForbiddenCharacter),
                    (0x2E, 0x2E, PathRefusal::Hidden),
                    (0x2F, 0x2F, PathRefusal::ForbiddenCharacter),
                    (0x5C, 0x5C, PathRefusal::ForbiddenCharacter),
                    (0x7F, 0x9F, PathRefusal::ForbiddenCharacter),
                ])
            }

            when the_component_is_a_directory {
                let directory = true;
                to refuses_controls_separators_and_the_dot {
                    equal(vec![
                        (0x00, 0x1F, PathRefusal::ForbiddenCharacter),
                        (0x2E, 0x2E, PathRefusal::Hidden),
                        (0x2F, 0x2F, PathRefusal::ForbiddenCharacter),
                        (0x5C, 0x5C, PathRefusal::ForbiddenCharacter),
                        (0x7F, 0x9F, PathRefusal::ForbiddenCharacter),
                    ])
                }
            }
        }
    }
}

fn asset_file(raw_tail: &str, depth: usize) -> Result<PathBuf, PathRefusal> {
    AssetPath::parse(raw_tail, depth).map(|asset| asset.relative().as_path().to_owned())
}

lets_expect! {
    expect(asset_file(raw_tail, depth)) as the_asset_path {
        let raw_tail = "/hello.txt";
        let depth = 0_usize;

        to names_the_file { equal(Ok(PathBuf::from("hello.txt"))) }

        when the_file_is_nested {
            let raw_tail = "/assets/css/app.css";
            to names_the_nested_file { equal(Ok(PathBuf::from("assets/css/app.css"))) }
        }

        when a_segment_is_percent_encoded {
            let raw_tail = "/foo%20bar";
            to names_the_decoded_file { equal(Ok(PathBuf::from("foo bar"))) }
        }

        when a_segment_decodes_to_utf8_outside_ascii {
            let raw_tail = "/r%C3%A9sum%C3%A9";
            to names_the_decoded_file { equal(Ok(PathBuf::from("résumé"))) }
        }

        when the_path_has_empty_segments {
            let raw_tail = "//a//b/";
            to skips_them { equal(Ok(PathBuf::from("a/b"))) }
        }

        when the_path_has_current_directory_segments {
            let raw_tail = "/./a/%2e";
            to skips_them { equal(Ok(PathBuf::from("a"))) }
        }

        when the_path_is_empty {
            let raw_tail = "";
            to is_refused_as_empty { equal(Err(PathRefusal::Empty)) }
        }

        when the_path_is_the_root {
            let raw_tail = "/";
            to is_refused_as_empty { equal(Err(PathRefusal::Empty)) }
        }

        when a_segment_is_a_parent_traversal {
            let raw_tail = "/a/../hello.txt";
            to is_refused_as_a_dot_segment { equal(Err(PathRefusal::DotSegment)) }
        }

        when a_parent_traversal_is_percent_encoded {
            let raw_tail = "/a/%2e%2E/hello.txt";
            to is_refused_as_a_dot_segment { equal(Err(PathRefusal::DotSegment)) }
        }

        when a_segment_is_not_utf8_after_decoding {
            let raw_tail = "/%80";
            to is_refused_as_not_utf8 { equal(Err(PathRefusal::NotUtf8)) }
        }

        when a_segment_encodes_a_separator {
            let raw_tail = "/a%2Fb";
            to is_refused_for_the_character { equal(Err(PathRefusal::ForbiddenCharacter)) }
        }

        when a_segment_encodes_a_backslash {
            let raw_tail = "/a%5Cb";
            to is_refused_for_the_character { equal(Err(PathRefusal::ForbiddenCharacter)) }
        }

        when a_segment_encodes_a_nul {
            let raw_tail = "/a%00b";
            to is_refused_for_the_character { equal(Err(PathRefusal::ForbiddenCharacter)) }
        }

        when a_segment_encodes_a_control_character {
            let raw_tail = "/a%1Bb";
            to is_refused_for_the_character { equal(Err(PathRefusal::ForbiddenCharacter)) }
        }

        when the_file_is_a_dotfile {
            let raw_tail = "/.env";
            to is_refused_as_hidden { equal(Err(PathRefusal::Hidden)) }
        }

        when the_well_known_directory_is_the_first_segment {
            let raw_tail = "/.well-known/acme-challenge/token";
            to names_the_file_in_it { equal(Ok(PathBuf::from(".well-known/acme-challenge/token"))) }

            when the_file_in_it_is_a_dotfile {
                let raw_tail = "/.well-known/.secret";
                to is_refused_as_hidden { equal(Err(PathRefusal::Hidden)) }
            }

            when the_served_directory_is_below_the_root {
                let depth = 1_usize;
                to is_refused_as_hidden { equal(Err(PathRefusal::Hidden)) }
            }
        }

        when the_well_known_name_is_the_file {
            let raw_tail = "/.well-known";
            to is_refused_as_hidden { equal(Err(PathRefusal::Hidden)) }
        }

        when the_well_known_directory_is_below_the_first_segment {
            let raw_tail = "/a/.well-known/x";
            to is_refused_as_hidden { equal(Err(PathRefusal::Hidden)) }
        }

        when the_served_directory_is_below_the_root {
            let depth = 1_usize;
            to names_the_file { equal(Ok(PathBuf::from("hello.txt"))) }
        }
    }
}

fn page_file(path: &str) -> Result<PathBuf, PathRefusal> {
    static_page_file(path).map(|file| file.as_path().to_owned())
}

lets_expect! {
    expect(page_file(path)) as the_static_page_file {
        let path = "/about";

        to appends_html_to_the_last_segment { equal(Ok(PathBuf::from("about.html"))) }

        when the_path_is_nested {
            let path = "/blog/post-1";
            to appends_html_to_the_last_segment { equal(Ok(PathBuf::from("blog/post-1.html"))) }
        }

        when the_path_is_the_root {
            let path = "/";
            to names_the_index_file { equal(Ok(PathBuf::from("index.html"))) }
        }

        when the_path_is_empty {
            let path = "";
            to names_the_index_file { equal(Ok(PathBuf::from("index.html"))) }
        }

        when the_path_ends_with_a_slash {
            let path = "/blog/";
            to names_the_index_file_of_the_directory { equal(Ok(PathBuf::from("blog/index.html"))) }
        }

        when the_path_has_empty_segments {
            let path = "//blog//post-1";
            to skips_them { equal(Ok(PathBuf::from("blog/post-1.html"))) }
        }

        when a_segment_is_the_current_directory {
            let path = "/blog/./post-1";
            to is_refused_as_a_dot_segment { equal(Err(PathRefusal::DotSegment)) }
        }

        when a_segment_is_an_encoded_parent_traversal {
            let path = "/blog/%2e%2e/post-1";
            to is_refused_as_a_dot_segment { equal(Err(PathRefusal::DotSegment)) }
        }

        when a_segment_is_not_utf8_after_decoding {
            let path = "/%FF";
            to is_refused_as_not_utf8 { equal(Err(PathRefusal::NotUtf8)) }
        }

        when a_segment_holds_a_backslash {
            let path = "/a\\b";
            to is_refused_for_the_character { equal(Err(PathRefusal::ForbiddenCharacter)) }
        }

        when a_segment_encodes_a_c0_control_character {
            let path = "/a%1Bb";
            to is_refused_for_the_character { equal(Err(PathRefusal::ForbiddenCharacter)) }
        }

        when a_segment_encodes_a_c1_control_character {
            let path = "/a%C2%85b";
            to is_refused_for_the_character { equal(Err(PathRefusal::ForbiddenCharacter)) }
        }

        when the_well_known_directory_is_the_first_segment {
            let path = "/.well-known/acme-challenge/token";
            to names_the_page_in_it { equal(Ok(PathBuf::from(".well-known/acme-challenge/token.html"))) }

            when the_path_ends_with_a_slash {
                let path = "/.well-known/";
                to names_the_index_file_in_it { equal(Ok(PathBuf::from(".well-known/index.html"))) }
            }
        }

        when the_last_segment_is_well_known {
            let path = "/.well-known";
            to is_refused_as_hidden { equal(Err(PathRefusal::Hidden)) }
        }

        when the_well_known_directory_is_below_the_first_segment {
            let path = "/blog/.well-known/x";
            to is_refused_as_hidden { equal(Err(PathRefusal::Hidden)) }
        }
    }
}
