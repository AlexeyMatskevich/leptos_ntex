use super::*;
use lets_expect::lets_expect;

/// Consecutive code points with one refusal.
#[derive(Debug, PartialEq)]
struct Run {
    /// The first code point.
    first: u32,
    /// The last code point.
    last: u32,
    /// The refusal of each code point.
    refusal: PathRefusal,
}

/// The characters of `codes` for which `outcome` is a refusal, as runs.
fn refusal_runs(
    codes: std::ops::RangeInclusive<u32>,
    outcome: impl Fn(char) -> Result<(), PathRefusal>,
) -> Vec<Run> {
    let mut runs: Vec<Run> = Vec::new();
    for character in codes.filter_map(char::from_u32) {
        let code = u32::from(character);
        let Err(refusal) = outcome(character) else {
            continue;
        };
        match runs.last_mut() {
            Some(Run {
                last,
                refusal: previous,
                ..
            }) if *last + 1 == code && *previous == refusal => *last = code,
            _ => runs.push(Run {
                first: code,
                last: code,
                refusal,
            }),
        }
    }
    runs
}

/// The names of one character, U+0000 to U+00FF, that [`storable`] refuses,
/// as runs.
fn refused_one_character_names(position: usize, directory: bool) -> Vec<Run> {
    refusal_runs(0x00..=0xFF, |character| {
        storable(&character.to_string(), position, directory)
    })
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

            when code_points_that_hfs_plus_ignores_come_before_it {
                let name = "\u{200C}\u{FEFF}.env";
                to is_refused_as_hidden { equal(Err(PathRefusal::Hidden)) }
            }
        }

        when the_name_is_well_known {
            let name = ".well-known";
            let directory = true;

            to accepts_the_directory_in_the_first_position { be_ok }

            when a_code_point_that_hfs_plus_ignores_comes_before_it {
                let name = "\u{200C}.well-known";
                to is_refused_as_hidden { equal(Err(PathRefusal::Hidden)) }
            }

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
                Run { first: 0x00, last: 0x1F, refusal: PathRefusal::ForbiddenCharacter },
                Run { first: 0x2E, last: 0x2E, refusal: PathRefusal::Hidden },
                Run { first: 0x2F, last: 0x2F, refusal: PathRefusal::ForbiddenCharacter },
                Run { first: 0x5C, last: 0x5C, refusal: PathRefusal::ForbiddenCharacter },
                Run { first: 0x7F, last: 0x9F, refusal: PathRefusal::ForbiddenCharacter },
            ])
        }

        when the_component_is_a_directory {
            let directory = true;
            to refuses_controls_separators_and_the_dot {
                equal(vec![
                    Run { first: 0x00, last: 0x1F, refusal: PathRefusal::ForbiddenCharacter },
                    Run { first: 0x2E, last: 0x2E, refusal: PathRefusal::Hidden },
                    Run { first: 0x2F, last: 0x2F, refusal: PathRefusal::ForbiddenCharacter },
                    Run { first: 0x5C, last: 0x5C, refusal: PathRefusal::ForbiddenCharacter },
                    Run { first: 0x7F, last: 0x9F, refusal: PathRefusal::ForbiddenCharacter },
                ])
            }
        }

        when the_component_is_below_the_first_position {
            let position = 1_usize;
            to refuses_controls_separators_and_the_dot {
                equal(vec![
                    Run { first: 0x00, last: 0x1F, refusal: PathRefusal::ForbiddenCharacter },
                    Run { first: 0x2E, last: 0x2E, refusal: PathRefusal::Hidden },
                    Run { first: 0x2F, last: 0x2F, refusal: PathRefusal::ForbiddenCharacter },
                    Run { first: 0x5C, last: 0x5C, refusal: PathRefusal::ForbiddenCharacter },
                    Run { first: 0x7F, last: 0x9F, refusal: PathRefusal::ForbiddenCharacter },
                ])
            }

            when the_component_is_a_directory {
                let directory = true;
                to refuses_controls_separators_and_the_dot {
                    equal(vec![
                        Run { first: 0x00, last: 0x1F, refusal: PathRefusal::ForbiddenCharacter },
                        Run { first: 0x2E, last: 0x2E, refusal: PathRefusal::Hidden },
                        Run { first: 0x2F, last: 0x2F, refusal: PathRefusal::ForbiddenCharacter },
                        Run { first: 0x5C, last: 0x5C, refusal: PathRefusal::ForbiddenCharacter },
                        Run { first: 0x7F, last: 0x9F, refusal: PathRefusal::ForbiddenCharacter },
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

        when a_parent_segment_is_percent_encoded_twice {
            let raw_tail = "/%252e%252e/hello.txt";
            to names_the_file_below_the_directory_of_that_name { equal(Ok(PathBuf::from("%2e%2e/hello.txt"))) }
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

        when a_directory_is_hidden_behind_a_code_point_that_hfs_plus_ignores {
            let raw_tail = "/%E2%80%8C.leptos-static-metadata/about.html";
            to is_refused_as_hidden { equal(Err(PathRefusal::Hidden)) }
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

fn artifact(path: &str) -> Result<(String, PathBuf), PathRefusal> {
    ArtifactPath::parse(path).map(|artifact| {
        (
            artifact.route().as_str().to_owned(),
            artifact.file().as_path().to_owned(),
        )
    })
}

fn page(route: &str, file: &str) -> Result<(String, PathBuf), PathRefusal> {
    Ok((route.to_owned(), PathBuf::from(file)))
}

lets_expect! {
    expect(artifact(path)) as the_artifact_path {
        let path = "/about";

        to renders_the_path_and_appends_html_to_the_last_segment { equal(page("/about", "about.html")) }

        when the_path_is_nested {
            let path = "/blog/post-1";
            to renders_the_path_and_appends_html_to_the_last_segment {
                equal(page("/blog/post-1", "blog/post-1.html"))
            }
        }

        when the_path_is_the_root {
            let path = "/";
            to renders_the_root_and_names_the_index_file { equal(page("/", "index.html")) }
        }

        when the_path_is_empty {
            let path = "";
            to renders_the_root_and_names_the_index_file { equal(page("/", "index.html")) }
        }

        when the_path_ends_with_a_slash {
            let path = "/blog/";
            to names_the_index_file_of_the_directory { equal(page("/blog/", "blog/index.html")) }
        }

        when the_path_does_not_begin_with_a_slash {
            let path = "about";
            to is_refused_as_not_absolute { equal(Err(PathRefusal::NotAbsolute)) }
        }

        when the_path_has_an_empty_leading_segment {
            let path = "//about";
            to is_refused_as_empty { equal(Err(PathRefusal::Empty)) }
        }

        when the_path_has_an_empty_interior_segment {
            let path = "/blog//post-1";
            to is_refused_as_empty { equal(Err(PathRefusal::Empty)) }
        }

        when the_path_ends_with_an_empty_segment_after_a_slash {
            let path = "/blog//";
            to is_refused_as_empty { equal(Err(PathRefusal::Empty)) }
        }

        when a_segment_is_the_current_directory {
            let path = "/blog/./post-1";
            to is_refused_as_a_dot_segment { equal(Err(PathRefusal::DotSegment)) }

            when it_is_percent_encoded {
                let path = "/blog/%2e/post-1";
                to is_refused_as_a_dot_segment { equal(Err(PathRefusal::DotSegment)) }
            }
        }

        when a_segment_is_a_parent_traversal {
            let path = "/static/../outside";
            to is_refused_as_a_dot_segment { equal(Err(PathRefusal::DotSegment)) }
        }

        when a_segment_is_an_encoded_parent_traversal {
            let path = "/blog/%2e%2E/post-1";
            to is_refused_as_a_dot_segment { equal(Err(PathRefusal::DotSegment)) }

            when the_hex_digits_are_lowercase {
                let path = "/blog/%2e%2e/post-1";
                to is_refused_as_a_dot_segment { equal(Err(PathRefusal::DotSegment)) }
            }

            when the_hex_digits_are_uppercase {
                let path = "/a/%2E%2E/b";
                to is_refused_as_a_dot_segment { equal(Err(PathRefusal::DotSegment)) }
            }
        }

        when a_letter_is_percent_encoded {
            let path = "/%61bout";
            to renders_the_decoded_path_and_names_its_file { equal(page("/about", "about.html")) }
        }

        when a_segment_encodes_a_space {
            let path = "/foo%20bar";
            to renders_the_encoded_path_and_names_the_decoded_file {
                equal(page("/foo%20bar", "foo bar.html"))
            }
        }

        when a_segment_holds_a_space {
            let path = "/foo bar";
            to renders_the_encoded_path_and_names_the_decoded_file {
                equal(page("/foo%20bar", "foo bar.html"))
            }
        }

        when a_segment_encodes_utf8_outside_ascii_in_lowercase_hex {
            let path = "/r%c3%a9sum%c3%a9";
            to renders_uppercase_hex_and_names_the_decoded_file {
                equal(page("/r%C3%A9sum%C3%A9", "résumé.html"))
            }
        }

        when a_segment_encodes_utf8_outside_ascii_in_uppercase_hex {
            let path = "/r%C3%A9sum%C3%A9";
            to renders_the_path_and_names_the_decoded_file {
                equal(page("/r%C3%A9sum%C3%A9", "résumé.html"))
            }
        }

        when a_segment_holds_text_outside_ascii {
            let path = "/résumé";
            to renders_the_encoded_path_and_names_the_text {
                equal(page("/r%C3%A9sum%C3%A9", "résumé.html"))
            }
        }

        when a_segment_holds_a_question_mark {
            let path = "/x?y";
            to renders_the_encoded_path_and_names_the_text { equal(page("/x%3Fy", "x?y.html")) }
        }

        when a_segment_holds_a_number_sign {
            let path = "/x#y";
            to renders_the_encoded_path_and_names_the_text { equal(page("/x%23y", "x#y.html")) }
        }

        when a_segment_begins_and_ends_with_a_caret_and_holds_one_inside {
            let path = "/^a^b^";
            to renders_the_encoded_path_and_names_the_text {
                equal(page("/%5Ea%5Eb%5E", "^a^b^.html"))
            }
        }

        when a_segment_holds_a_percent_sign_that_encodes_nothing {
            let path = "/50%";
            to renders_the_encoded_sign_and_names_the_text { equal(page("/50%25", "50%.html")) }
        }

        when a_segment_encodes_a_percent_sign {
            let path = "/a%2541";
            to renders_the_encoded_sign_and_names_the_decoded_text {
                equal(page("/a%2541", "a%41.html"))
            }
        }

        when a_segment_is_not_utf8_after_decoding {
            let path = "/%FF";
            to is_refused_as_not_utf8 { equal(Err(PathRefusal::NotUtf8)) }

            when the_byte_is_inside_a_name {
                let path = "/file%FFname";
                to is_refused_as_not_utf8 { equal(Err(PathRefusal::NotUtf8)) }
            }
        }

        when a_segment_holds_a_nul {
            let path = "/a\0b";
            to is_refused_for_the_character { equal(Err(PathRefusal::ForbiddenCharacter)) }
        }

        when a_segment_holds_a_backslash {
            let path = "/a\\b";
            to is_refused_for_the_character { equal(Err(PathRefusal::ForbiddenCharacter)) }
        }

        when a_segment_encodes_a_backslash {
            let path = "/a%5Cb";
            to is_refused_for_the_character { equal(Err(PathRefusal::ForbiddenCharacter)) }
        }

        when a_segment_encodes_a_separator {
            let path = "/static/subdir%2F.env";
            to is_refused_for_the_character { equal(Err(PathRefusal::ForbiddenCharacter)) }

            when the_separator_begins_the_first_segment {
                let path = "/%2Fetc";
                to is_refused_for_the_character { equal(Err(PathRefusal::ForbiddenCharacter)) }
            }
        }

        when a_segment_encodes_a_c0_control_character {
            let path = "/a%1Bb";
            to is_refused_for_the_character { equal(Err(PathRefusal::ForbiddenCharacter)) }

            when the_character_is_nul {
                let path = "/a%00b";
                to is_refused_for_the_character { equal(Err(PathRefusal::ForbiddenCharacter)) }
            }
        }

        when a_segment_encodes_a_c1_control_character {
            let path = "/a%C2%85b";
            to is_refused_for_the_character { equal(Err(PathRefusal::ForbiddenCharacter)) }
        }

        when a_segment_is_a_dotfile {
            let path = "/static/.env";
            to is_refused_as_hidden { equal(Err(PathRefusal::Hidden)) }

            when a_code_point_that_hfs_plus_ignores_comes_before_its_dot {
                let path = "/static/%E2%80%8C.env";
                to is_refused_as_hidden { equal(Err(PathRefusal::Hidden)) }
            }
        }

        when a_segment_holds_an_emoji_joined_by_a_zero_width_joiner {
            let path = "/\u{1F469}\u{200D}\u{1F4BB}";
            to renders_the_encoded_path_and_names_the_text {
                equal(page("/%F0%9F%91%A9%E2%80%8D%F0%9F%92%BB", "\u{1F469}\u{200D}\u{1F4BB}.html"))
            }
        }

        when the_well_known_directory_is_the_first_segment {
            let path = "/.well-known/acme-challenge/token";
            to names_the_page_in_it {
                equal(page("/.well-known/acme-challenge/token", ".well-known/acme-challenge/token.html"))
            }

            when the_path_ends_with_a_slash {
                let path = "/.well-known/";
                to names_the_index_file_in_it { equal(page("/.well-known/", ".well-known/index.html")) }
            }

            when the_page_in_it_is_a_dotfile {
                let path = "/.well-known/.secret";
                to is_refused_as_hidden { equal(Err(PathRefusal::Hidden)) }
            }

            when a_parent_traversal_follows_it {
                let path = "/.well-known/../etc/passwd";
                to is_refused_as_a_dot_segment { equal(Err(PathRefusal::DotSegment)) }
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

        when the_last_segment_is_index {
            let path = "/index";
            to is_refused_as_a_reserved_name { equal(Err(PathRefusal::ReservedName)) }

            when the_path_is_nested {
                let path = "/blog/index";
                to is_refused_as_a_reserved_name { equal(Err(PathRefusal::ReservedName)) }
            }

            when a_letter_of_it_is_percent_encoded {
                let path = "/%69ndex";
                to is_refused_as_a_reserved_name { equal(Err(PathRefusal::ReservedName)) }
            }

            when it_differs_in_case {
                let path = "/Index";
                to is_refused_as_a_reserved_name { equal(Err(PathRefusal::ReservedName)) }
            }

            when a_code_point_that_hfs_plus_ignores_is_inside_it {
                let path = "/ind%E2%80%8Cex";
                to is_refused_as_a_reserved_name { equal(Err(PathRefusal::ReservedName)) }
            }
        }

        when the_last_segment_extends_index {
            let path = "/indexes";
            to renders_the_path_and_appends_html_to_the_last_segment {
                equal(page("/indexes", "indexes.html"))
            }

            when it_is_the_name_of_the_index_file {
                let path = "/index.html";
                to renders_the_path_and_appends_html_to_the_last_segment {
                    equal(page("/index.html", "index.html.html"))
                }
            }
        }

        when a_directory_segment_is_index {
            let path = "/index/x";
            to renders_the_path_and_appends_html_to_the_last_segment {
                equal(page("/index/x", "index/x.html"))
            }
        }

        when a_directory_segment_ends_with_html {
            let path = "/docs/guide.html/x";
            to is_refused_as_a_reserved_name { equal(Err(PathRefusal::ReservedName)) }

            when the_path_ends_with_a_slash_after_it {
                let path = "/docs/guide.html/";
                to is_refused_as_a_reserved_name { equal(Err(PathRefusal::ReservedName)) }
            }

            when it_is_above_the_parent_of_the_page {
                let path = "/a.html/b/c";
                to is_refused_as_a_reserved_name { equal(Err(PathRefusal::ReservedName)) }
            }

            when its_dot_is_percent_encoded {
                let path = "/docs/guide%2Ehtml/x";
                to is_refused_as_a_reserved_name { equal(Err(PathRefusal::ReservedName)) }
            }

            when the_suffix_differs_in_case {
                let path = "/docs/guide.HTML/x";
                to is_refused_as_a_reserved_name { equal(Err(PathRefusal::ReservedName)) }
            }

            when a_code_point_that_hfs_plus_ignores_follows_it {
                let path = "/docs/guide.html%EF%BB%BF/x";
                to is_refused_as_a_reserved_name { equal(Err(PathRefusal::ReservedName)) }
            }
        }

        when a_directory_segment_ends_with_text_outside_ascii {
            let path = "/docs/\u{754C}\u{754C}/x";
            to renders_the_encoded_path_and_names_the_text {
                equal(page("/docs/%E7%95%8C%E7%95%8C/x", "docs/\u{754C}\u{754C}/x.html"))
            }
        }

        when a_directory_segment_ends_with_another_suffix {
            let path = "/docs/guide.htm/x";
            to renders_the_path_and_appends_html_to_the_last_segment {
                equal(page("/docs/guide.htm/x", "docs/guide.htm/x.html"))
            }
        }

        when the_last_segment_ends_with_html {
            let path = "/docs/guide.html";
            to renders_the_path_and_appends_html_to_the_last_segment {
                equal(page("/docs/guide.html", "docs/guide.html.html"))
            }
        }
    }
}

/// Where a text is put for the rule for names.
#[derive(Clone, Copy, Debug)]
enum Spot {
    /// The last segment of the page path `/<text>`.
    LastSegment,
    /// The last segment of the page path `/blog/<text>`.
    NestedLastSegment,
    /// After `guide` in a segment before the last one: `/docs/guide<text>/x`.
    DirectorySuffix,
    /// As [`Spot::DirectorySuffix`], in the path `/docs/guide<text>/`.
    DirectorySuffixBeforeSlash,
    /// After `guide` in the last segment: `/docs/guide<text>`.
    LastSegmentSuffix,
    /// The name of a file in the first position below the site root.
    FileName,
    /// The name of a directory in the first position below the site root.
    DirectoryName,
}

/// Whether the rule for names accepts `text` at `spot`.
fn outcome_at(spot: Spot, text: &str) -> Result<(), PathRefusal> {
    let page = |path: String| ArtifactPath::parse(&path).map(|_| ());
    match spot {
        Spot::LastSegment => page(format!("/{text}")),
        Spot::NestedLastSegment => page(format!("/blog/{text}")),
        Spot::DirectorySuffix => page(format!("/docs/guide{text}/x")),
        Spot::DirectorySuffixBeforeSlash => page(format!("/docs/guide{text}/")),
        Spot::LastSegmentSuffix => page(format!("/docs/guide{text}")),
        Spot::FileName => storable(text, 0, false),
        Spot::DirectoryName => storable(text, 0, true),
    }
}

/// The spellings of `word` in each combination of the ASCII case of its
/// letters.
fn case_spellings(word: &str) -> Vec<String> {
    word.chars()
        .fold(vec![String::new()], |spellings, character| {
            let mut forms = vec![
                character.to_ascii_lowercase(),
                character.to_ascii_uppercase(),
            ];
            forms.dedup();
            spellings
                .iter()
                .flat_map(|spelling| forms.iter().map(move |form| format!("{spelling}{form}")))
                .collect()
        })
}

/// The outcomes of the rule for names for each spelling of
/// [`case_spellings`] of `word` at `spot`, each outcome once, and the number
/// of spellings.
fn case_spelling_outcomes(word: &str, spot: Spot) -> (Vec<Result<(), PathRefusal>>, usize) {
    let spellings = case_spellings(word);
    let mut outcomes = Vec::new();
    for spelling in &spellings {
        let outcome = outcome_at(spot, spelling);
        if !outcomes.contains(&outcome) {
            outcomes.push(outcome);
        }
    }
    (outcomes, spellings.len())
}

lets_expect! {
    expect(case_spelling_outcomes(word, spot)) as the_ascii_case_of_a_reserved_name {
        let word = "index";
        let spot = Spot::LastSegment;

        to refuses_each_of_the_32_spellings {
            equal((vec![Err(PathRefusal::ReservedName)], 32))
        }

        when the_page_is_nested {
            let spot = Spot::NestedLastSegment;
            to refuses_each_of_the_32_spellings {
                equal((vec![Err(PathRefusal::ReservedName)], 32))
            }
        }

        when the_word_extends_index {
            let word = "indexes";
            to accepts_each_of_the_128_spellings { equal((vec![Ok(())], 128)) }
        }

        when the_word_holds_a_code_point_that_hfs_plus_ignores {
            let word = "in\u{200C}dex";
            to refuses_each_of_the_32_spellings {
                equal((vec![Err(PathRefusal::ReservedName)], 32))
            }
        }

        when the_word_is_the_suffix_of_a_directory {
            let word = ".html";
            let spot = Spot::DirectorySuffix;

            to refuses_each_of_the_16_spellings {
                equal((vec![Err(PathRefusal::ReservedName)], 16))
            }

            when the_path_ends_with_a_slash_after_it {
                let spot = Spot::DirectorySuffixBeforeSlash;
                to refuses_each_of_the_16_spellings {
                    equal((vec![Err(PathRefusal::ReservedName)], 16))
                }
            }

            when the_suffix_holds_a_code_point_that_hfs_plus_ignores {
                let word = ".ht\u{200C}ml";
                to refuses_each_of_the_16_spellings {
                    equal((vec![Err(PathRefusal::ReservedName)], 16))
                }
            }

            when the_suffix_is_another {
                let word = ".htm";
                to accepts_each_of_the_8_spellings { equal((vec![Ok(())], 8)) }
            }

            when the_suffix_ends_the_last_segment {
                let spot = Spot::LastSegmentSuffix;
                to accepts_each_of_the_16_spellings { equal((vec![Ok(())], 16)) }
            }
        }
    }
}

/// Where [`placed`] puts a code point in a word.
#[derive(Clone, Copy, Debug)]
enum Placement {
    /// Before the first character.
    Start,
    /// After the first half of the bytes of the word, which is ASCII.
    Middle,
    /// After the last character.
    End,
}

/// `word` with `character` at `placement`.
fn placed(word: &str, character: char, placement: Placement) -> String {
    let (head, tail) = match placement {
        Placement::Start => ("", word),
        Placement::Middle => word.split_at(word.len() / 2),
        Placement::End => (word, ""),
    };
    format!("{head}{character}{tail}")
}

/// The code points of the basic multilingual plane above ASCII, U+0080 to
/// U+FFFF, for which the rule for names refuses `word` at `spot` with the
/// code point at `placement`, as runs.
fn refused_code_points(word: &str, spot: Spot, placement: Placement) -> Vec<Run> {
    refusal_runs(0x80..=0xFFFF, |character| {
        outcome_at(spot, &placed(word, character, placement))
    })
}

lets_expect! {
    expect(refused_code_points(word, spot, placement)) as the_code_point_in_a_name {
        let word = "page";
        let spot = Spot::LastSegment;
        let placement = Placement::Start;

        to refuses_only_the_c1_control_characters {
            equal(vec![Run { first: 0x80, last: 0x9F, refusal: PathRefusal::ForbiddenCharacter }])
        }

        when the_code_point_is_in_the_middle {
            let placement = Placement::Middle;
            to refuses_only_the_c1_control_characters {
                equal(vec![Run { first: 0x80, last: 0x9F, refusal: PathRefusal::ForbiddenCharacter }])
            }
        }

        when the_code_point_is_at_the_end {
            let placement = Placement::End;
            to refuses_only_the_c1_control_characters {
                equal(vec![Run { first: 0x80, last: 0x9F, refusal: PathRefusal::ForbiddenCharacter }])
            }
        }

        when the_word_is_index {
            let word = "index";

            to reserves_the_name_with_a_code_point_that_hfs_plus_ignores {
                equal(vec![
                    Run { first: 0x80, last: 0x9F, refusal: PathRefusal::ForbiddenCharacter },
                    Run { first: 0x200C, last: 0x200F, refusal: PathRefusal::ReservedName },
                    Run { first: 0x202A, last: 0x202E, refusal: PathRefusal::ReservedName },
                    Run { first: 0x206A, last: 0x206F, refusal: PathRefusal::ReservedName },
                    Run { first: 0xFEFF, last: 0xFEFF, refusal: PathRefusal::ReservedName },
                ])
            }

            when the_code_point_is_in_the_middle {
                let placement = Placement::Middle;
                to reserves_the_name_with_a_code_point_that_hfs_plus_ignores {
                    equal(vec![
                        Run { first: 0x80, last: 0x9F, refusal: PathRefusal::ForbiddenCharacter },
                        Run { first: 0x200C, last: 0x200F, refusal: PathRefusal::ReservedName },
                        Run { first: 0x202A, last: 0x202E, refusal: PathRefusal::ReservedName },
                        Run { first: 0x206A, last: 0x206F, refusal: PathRefusal::ReservedName },
                        Run { first: 0xFEFF, last: 0xFEFF, refusal: PathRefusal::ReservedName },
                    ])
                }
            }

            when the_code_point_is_at_the_end {
                let placement = Placement::End;
                to reserves_the_name_with_a_code_point_that_hfs_plus_ignores {
                    equal(vec![
                        Run { first: 0x80, last: 0x9F, refusal: PathRefusal::ForbiddenCharacter },
                        Run { first: 0x200C, last: 0x200F, refusal: PathRefusal::ReservedName },
                        Run { first: 0x202A, last: 0x202E, refusal: PathRefusal::ReservedName },
                        Run { first: 0x206A, last: 0x206F, refusal: PathRefusal::ReservedName },
                        Run { first: 0xFEFF, last: 0xFEFF, refusal: PathRefusal::ReservedName },
                    ])
                }
            }
        }

        when the_word_is_the_suffix_of_a_directory {
            let word = ".html";
            let spot = Spot::DirectorySuffix;

            to reserves_the_name_whatever_code_point_comes_before_the_suffix {
                equal(vec![
                    Run { first: 0x80, last: 0xD7FF, refusal: PathRefusal::ReservedName },
                    Run { first: 0xE000, last: 0xFFFF, refusal: PathRefusal::ReservedName },
                ])
            }

            when the_code_point_is_in_the_middle {
                let placement = Placement::Middle;
                to reserves_the_name_with_a_code_point_that_hfs_plus_ignores {
                    equal(vec![
                        Run { first: 0x80, last: 0x9F, refusal: PathRefusal::ForbiddenCharacter },
                        Run { first: 0x200C, last: 0x200F, refusal: PathRefusal::ReservedName },
                        Run { first: 0x202A, last: 0x202E, refusal: PathRefusal::ReservedName },
                        Run { first: 0x206A, last: 0x206F, refusal: PathRefusal::ReservedName },
                        Run { first: 0xFEFF, last: 0xFEFF, refusal: PathRefusal::ReservedName },
                    ])
                }
            }

            when the_code_point_is_at_the_end {
                let placement = Placement::End;
                to reserves_the_name_with_a_code_point_that_hfs_plus_ignores {
                    equal(vec![
                        Run { first: 0x80, last: 0x9F, refusal: PathRefusal::ForbiddenCharacter },
                        Run { first: 0x200C, last: 0x200F, refusal: PathRefusal::ReservedName },
                        Run { first: 0x202A, last: 0x202E, refusal: PathRefusal::ReservedName },
                        Run { first: 0x206A, last: 0x206F, refusal: PathRefusal::ReservedName },
                        Run { first: 0xFEFF, last: 0xFEFF, refusal: PathRefusal::ReservedName },
                    ])
                }
            }
        }

        // A name that begins with `.` is hidden whatever follows the dot, so
        // only a code point before the dot is a state of this word.
        when the_word_begins_with_a_dot {
            let word = ".env";
            let spot = Spot::FileName;

            to hides_the_name_with_a_code_point_that_hfs_plus_ignores_before_it {
                equal(vec![
                    Run { first: 0x80, last: 0x9F, refusal: PathRefusal::ForbiddenCharacter },
                    Run { first: 0x200C, last: 0x200F, refusal: PathRefusal::Hidden },
                    Run { first: 0x202A, last: 0x202E, refusal: PathRefusal::Hidden },
                    Run { first: 0x206A, last: 0x206F, refusal: PathRefusal::Hidden },
                    Run { first: 0xFEFF, last: 0xFEFF, refusal: PathRefusal::Hidden },
                ])
            }

            when the_component_is_a_directory {
                let word = ".leptos-static-metadata";
                let spot = Spot::DirectoryName;
                to hides_the_name_with_a_code_point_that_hfs_plus_ignores_before_it {
                    equal(vec![
                        Run { first: 0x80, last: 0x9F, refusal: PathRefusal::ForbiddenCharacter },
                        Run { first: 0x200C, last: 0x200F, refusal: PathRefusal::Hidden },
                        Run { first: 0x202A, last: 0x202E, refusal: PathRefusal::Hidden },
                        Run { first: 0x206A, last: 0x206F, refusal: PathRefusal::Hidden },
                        Run { first: 0xFEFF, last: 0xFEFF, refusal: PathRefusal::Hidden },
                    ])
                }
            }
        }
    }
}

fn route(raw: &str) -> Result<String, PathRefusal> {
    RoutePath::canonical(raw).map(|route| route.as_str().to_owned())
}

lets_expect! {
    expect(route(raw)) as the_route_path {
        let raw = "/about";

        to keeps_the_path { equal(Ok("/about".to_owned())) }

        when the_path_is_empty {
            let raw = "";
            to is_the_root { equal(Ok("/".to_owned())) }
        }

        when the_path_has_empty_segments {
            let raw = "//a//b/";
            to keeps_them { equal(Ok("//a//b/".to_owned())) }
        }

        when the_path_does_not_begin_with_a_slash {
            let raw = "a/b";
            to is_refused_as_not_absolute { equal(Err(PathRefusal::NotAbsolute)) }
        }

        when a_segment_is_a_dot_segment {
            let raw = "/a/./b";
            to is_refused_as_a_dot_segment { equal(Err(PathRefusal::DotSegment)) }
        }

        when a_segment_is_an_encoded_parent_traversal {
            let raw = "/a/%2E%2e/b";
            to is_refused_as_a_dot_segment { equal(Err(PathRefusal::DotSegment)) }
        }

        when a_segment_begins_with_dots {
            let raw = "/a/..b";
            to keeps_the_path { equal(Ok("/a/..b".to_owned())) }
        }

        when a_segment_encodes_a_separator_in_lowercase_hex {
            let raw = "/a%2fb";
            to keeps_the_separator_encoded_in_uppercase_hex { equal(Ok("/a%2Fb".to_owned())) }
        }

        when a_segment_is_not_utf8_after_decoding {
            let raw = "/a%ff";
            to keeps_the_bytes_encoded_in_uppercase_hex { equal(Ok("/a%FF".to_owned())) }
        }

        when a_percent_sign_encodes_nothing {
            let raw = "/%zz%4";
            to encodes_the_sign { equal(Ok("/%25zz%254".to_owned())) }
        }
    }
}

/// The bytes of a segment that [`RoutePath::canonical`] writes as they are
/// when the segment spells them `%XX`, as a string of those characters.
fn literal_bytes() -> String {
    (0x00..=0xFF_u8)
        .filter(|byte| {
            route(&format!("/a%{byte:02X}b")).as_deref()
                == Ok(format!("/a{}b", char::from(*byte)).as_str())
        })
        .map(char::from)
        .collect()
}

lets_expect! {
    expect(literal_bytes()) as the_bytes_a_route_writes_as_they_are {
        to are_printable_ascii_but_the_delimiters_and_the_characters_that_url_parsers_encode {
            equal(
                "!$&'()*+,-.0123456789:;=@ABCDEFGHIJKLMNOPQRSTUVWXYZ[]_abcdefghijklmnopqrstuvwxyz|~"
                    .to_owned()
            )
        }
    }
}

/// How one byte is written in a path segment.
#[derive(Clone, Copy, Debug)]
enum Spelling {
    /// The byte itself; only an ASCII byte other than `/`, which separates
    /// segments.
    Literal,
    /// `%xx`.
    Lowercase,
    /// `%XX`.
    Uppercase,
}

/// The path `/<byte>a<byte>b<byte>`, whose segment begins and ends with the
/// byte and holds it inside, with each written as `spelling`, if the spelling
/// can write it.
///
/// [`RoutePath::canonical`] encodes a segment byte by byte, and the handlers
/// compare the whole path of a request with its result, so where a byte
/// stands and how often is covered here and not for each handler.
fn spelled(byte: u8, spelling: Spelling) -> Option<String> {
    match spelling {
        Spelling::Literal => {
            let c = char::from(byte);
            (byte.is_ascii() && byte != b'/').then(|| format!("/{c}a{c}b{c}"))
        }
        Spelling::Lowercase => Some(format!("/%{byte:02x}a%{byte:02x}b%{byte:02x}")),
        Spelling::Uppercase => Some(format!("/%{byte:02X}a%{byte:02X}b%{byte:02X}")),
    }
}

/// A property of the route of one byte.
#[derive(Clone, Copy, Debug)]
enum RouteProperty {
    /// The route is its own route.
    Idempotent,
    /// Every spelling of the byte gives the route of `%XX`.
    OneSpelling,
    /// The path of the URL that Leptos parses from `http://leptos<route>` is
    /// the route.
    KeptByLeptos,
    /// The request of a static render of the route is built, with no query,
    /// and its path is the route.
    KeptByTheStaticRenderRequest,
}

/// Whether the request of a static render of `route` is built, with no
/// query, and its path is `route`.
fn kept_by_the_static_render_request(route: &RoutePath) -> bool {
    crate::synthetic::static_render_request(route)
        .is_ok_and(|request| request.query_string().is_empty() && request.path() == route.as_str())
}

/// The bytes 0x00 to 0xFF for which a spelling of the byte has a route that
/// does not have `property`.
fn bytes_without(property: RouteProperty) -> Vec<u8> {
    let spellings = [Spelling::Literal, Spelling::Lowercase, Spelling::Uppercase];
    (0x00..=0xFF_u8)
        .filter(|&byte| {
            let reference = spelled(byte, Spelling::Uppercase).map(|path| route(&path));
            spellings.iter().any(|&spelling| {
                let Some(path) = spelled(byte, spelling) else {
                    return false;
                };
                let Ok(route) = route(&path) else {
                    return true;
                };
                match property {
                    RouteProperty::Idempotent => {
                        self::route(&route).as_deref() != Ok(route.as_str())
                    }
                    RouteProperty::OneSpelling => reference.as_ref() != Some(&Ok(route.clone())),
                    RouteProperty::KeptByLeptos => {
                        leptos_router::location::RequestUrl::new(&format!("http://leptos{route}"))
                            .parse()
                            .map(|url| url.path().to_owned())
                            .as_deref()
                            != Ok(route.as_str())
                    }
                    RouteProperty::KeptByTheStaticRenderRequest => {
                        !kept_by_the_static_render_request(
                            &RoutePath::canonical(&path).expect("a route"),
                        )
                    }
                }
            })
        })
        .collect()
}

lets_expect! {
    expect(bytes_without(property)) as the_route_of_one_byte {
        let property = RouteProperty::Idempotent;

        to is_its_own_route_for_each_byte { equal(Vec::<u8>::new()) }

        when the_byte_is_spelled_in_each_way {
            let property = RouteProperty::OneSpelling;
            to is_one_route_for_each_byte { equal(Vec::<u8>::new()) }
        }

        when leptos_parses_it_from_a_url {
            let property = RouteProperty::KeptByLeptos;
            to is_kept_as_the_path_for_each_byte { equal(Vec::<u8>::new()) }
        }

        when a_static_render_requests_it {
            let property = RouteProperty::KeptByTheStaticRenderRequest;
            to is_kept_as_the_path_without_a_query_for_each_byte { equal(Vec::<u8>::new()) }
        }
    }
}

/// Paths that static generation resolves or that requests name; none is
/// longer than 4 KiB.
const PATH_STRINGS: &[&str] = &[
    "/about",
    "/",
    "",
    "/blog/",
    "/hello world",
    "/x?y",
    "/x?",
    "/x#y",
    "/#",
    "/50%",
    "/%",
    "/a%41",
    "/a%2541",
    "/foo%20bar",
    "/caf%C3%A9",
    "/café",
    "/界/%E7%95%8C",
    "/😀",
    "/a/b",
    "/a b/c?d#e%f",
    "/[x]{y}|^`\"<>",
];

/// The strings of [`PATH_STRINGS`], and the same strings repeated to 4 KiB,
/// whose artifact has a route that the request of a static render does not
/// keep with no query as its own path, or whose segments decode to bytes
/// other than those of the string.
fn paths_whose_route_differs() -> Vec<String> {
    let decoded = |path: &str| {
        path.split('/')
            .map(|segment| percent_encoding::percent_decode_str(segment).collect::<Vec<u8>>())
            .collect::<Vec<_>>()
    };
    let paths: Vec<String> = PATH_STRINGS
        .iter()
        .map(|path| path.to_string())
        .chain(
            PATH_STRINGS
                .iter()
                .filter(|path| path.len() > 1)
                .map(|path| path.repeat(4096 / path.len())),
        )
        .collect();
    assert!(
        paths.iter().all(|path| path.len() <= 4096),
        "the property is written for paths of at most 4 KiB; revisit it for longer paths"
    );
    paths
        .into_iter()
        .filter(|path| {
            let Ok(artifact) = ArtifactPath::parse(path) else {
                return false;
            };
            let route = artifact.route();
            let input = if path.is_empty() { "/" } else { path.as_str() };
            !kept_by_the_static_render_request(route) || decoded(route.as_str()) != decoded(input)
        })
        .collect()
}

lets_expect! {
    expect(paths_whose_route_differs()) as the_route_of_a_path_string {
        to is_a_uri_path_that_decodes_to_the_string { equal(Vec::<String>::new()) }
    }
}

/// Two paths.
type PathPair = (&'static str, &'static str);

/// Pairs of paths. A path that [`ArtifactPath::parse`] refuses names no
/// artifact, so a pair with such a path shares nothing.
const ARTIFACT_PAIRS: &[PathPair] = &[
    ("/about", "/%61bout"),
    ("/about", "/abou%74"),
    ("/about", "/About"),
    ("/r%C3%A9sum%C3%A9", "/r%c3%a9sum%c3%a9"),
    ("/résumé", "/r%C3%A9sum%C3%A9"),
    ("/a b", "/a%20b"),
    ("/x?y", "/x%3Fy"),
    ("/x?y", "/x"),
    ("/50%", "/50%25"),
    ("/a%2541", "/aA"),
    ("/x/", "/x"),
    ("/x/y", "/x-y"),
    ("/", ""),
    ("/", "/index"),
    ("/", "/%69ndex"),
    ("/", "/index.html"),
    ("/x/", "/x/index"),
    ("/x/", "/x/index.html"),
    ("/docs/guide", "/docs/guide.html/x"),
    ("/docs/guide", "/docs/guide.html/"),
    ("/docs/guide", "/docs/guide/"),
    ("/a", "/a.html/b/c"),
];

/// The artifacts of both paths of `pair`, or `None` when a path is refused.
fn artifact_pair(pair: PathPair) -> Option<((String, PathBuf), (String, PathBuf))> {
    Some((artifact(pair.0).ok()?, artifact(pair.1).ok()?))
}

/// Pairs of [`ARTIFACT_PAIRS`] by what their artifacts share.
#[derive(Debug, PartialEq)]
struct SharedArtifacts {
    /// The pairs whose artifacts share a file.
    sharing_a_file: Vec<PathPair>,
    /// The pairs whose artifacts share a file but not a route or a route but
    /// not a file.
    sharing_one_of_file_and_route: Vec<PathPair>,
}

/// The pairs of [`ARTIFACT_PAIRS`] whose artifacts share a file, and
/// separately those whose artifacts share a file but not a route or a route
/// but not a file.
fn shared_artifacts() -> SharedArtifacts {
    let mut shared = Vec::new();
    let mut split = Vec::new();
    for &pair in ARTIFACT_PAIRS {
        let Some((first_artifact, second_artifact)) = artifact_pair(pair) else {
            continue;
        };
        let same_route = first_artifact.0 == second_artifact.0;
        let same_file = first_artifact.1 == second_artifact.1;
        if same_file {
            shared.push(pair);
        }
        if same_file != same_route {
            split.push(pair);
        }
    }
    SharedArtifacts {
        sharing_a_file: shared,
        sharing_one_of_file_and_route: split,
    }
}

/// The pairs of [`ARTIFACT_PAIRS`] where the file of one artifact is a
/// directory of the file of the other.
fn nested_artifacts() -> Vec<PathPair> {
    ARTIFACT_PAIRS
        .iter()
        .copied()
        .filter(|&pair| {
            artifact_pair(pair).is_some_and(|((_, first), (_, second))| {
                first != second && (first.starts_with(&second) || second.starts_with(&first))
            })
        })
        .collect()
}

lets_expect! {
    expect(shared_artifacts()) as the_artifact_identity {
        to shares_the_file_exactly_where_the_route_is_shared {
            equal(SharedArtifacts {
                sharing_a_file: vec![
                    ("/about", "/%61bout"),
                    ("/about", "/abou%74"),
                    ("/r%C3%A9sum%C3%A9", "/r%c3%a9sum%c3%a9"),
                    ("/résumé", "/r%C3%A9sum%C3%A9"),
                    ("/a b", "/a%20b"),
                    ("/x?y", "/x%3Fy"),
                    ("/50%", "/50%25"),
                    ("/", ""),
                ],
                sharing_one_of_file_and_route: Vec::new(),
            })
        }
    }
}

lets_expect! {
    expect(nested_artifacts()) as the_artifact_nesting {
        to stores_no_page_in_a_directory_of_another_page { equal(Vec::<PathPair>::new()) }
    }
}
