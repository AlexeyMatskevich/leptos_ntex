//! The patterns of ntex-router that [`NtexPattern::from_segments`] writes
//! for the path of a Leptos route, and the names that `ResourceDef::new` of
//! ntex-router reads.

use super::{
    ListedRoute, LiteralRoute, NoListing, NtexPattern, PathSegment, compared, listing_patterns,
};
use crate::tests::support::characters::{BEYOND_ASCII, Position, characters, spelled};
use leptos_router::{
    ExpandOptionals, MatchNestedRoutes, NestedRoute, OptionalParamSegment, ParamSegment,
    PossibleRouteMatch, RouteDefs, RouteListing, StaticSegment, WildcardSegment,
};
use lets_expect::lets_expect;
use std::collections::{BTreeSet, HashSet};
use std::panic::AssertUnwindSafe;
use std::sync::Arc;

/// Whether `ResourceDef::new` of ntex-router reads `pattern` without a
/// panic.
fn read(pattern: impl ntex::router::IntoPattern + std::panic::UnwindSafe) -> bool {
    crate::tests::support::panics::quiet(|| {
        std::panic::catch_unwind(|| ntex::router::ResourceDef::new(pattern)).is_ok()
    })
}

/// The characters of [`characters`] other than `{`, `}`, `:` and `/` for
/// which `ResourceDef::new` reads the pattern `/{name}`, where `name` is the
/// character at `position` ([`spelled`]), in the order of [`characters`].
///
/// Of the four characters left out, `{` opens a nested brace, `}` ends the
/// parameter and `:` splits it into a name and a regex in the grammar of
/// ntex-router (src/resource.rs of ntex-router 1.1.0, lines 267-291) rather
/// than standing in its name.
///
/// A `>` after the first character of a name ends the name of the group of
/// the regex that ntex-router builds for the parameter, so that pattern is
/// read without a panic, as a parameter named by the characters before the
/// `>` whose value begins with the characters after it.
fn read_in_names(position: Position) -> String {
    characters()
        .into_iter()
        .filter(|c| !['{', '}', ':', '/'].contains(c))
        .filter(|&c| read(format!("/{{{}}}", spelled(c, position))))
        .collect()
}

lets_expect! {
    expect(read_in_names(position)) as the_characters_that_ntex_router_reads_in_the_name_of_a_parameter {
        let position = Position::First;

        to are_the_underscore_and_the_letters {
            equal("ABCDEFGHIJKLMNOPQRSTUVWXYZ_abcdefghijklmnopqrstuvwxyzé".to_owned())
        }

        when the_character_is_inside_the_name {
            let position = Position::Middle;
            to are_the_underscore_the_letters_the_digits_and_the_end_of_a_group_name {
                equal("0123456789>ABCDEFGHIJKLMNOPQRSTUVWXYZ_abcdefghijklmnopqrstuvwxyzé²٣".to_owned())
            }
        }
        when the_character_ends_the_name {
            let position = Position::Last;
            to are_the_underscore_the_letters_the_digits_and_the_end_of_a_group_name {
                equal("0123456789>ABCDEFGHIJKLMNOPQRSTUVWXYZ_abcdefghijklmnopqrstuvwxyzé²٣".to_owned())
            }
        }
    }

    expect(read("/{}")) as the_reading_of_a_parameter_with_an_empty_name {
        to fails { be_false }
    }
}

/// A shape of route path in the tables of [`unread`].
#[derive(Clone, Copy, Debug)]
enum Shape {
    /// `/p/:<name>`.
    Param,
    /// `/p/*<name>`.
    Wildcard,
    /// `/<text>`, the last text of the path.
    LastText,
    /// `/<text>/:id`.
    TextBeforeAParameter,
    /// `/<text>/*rest`, whose alias ends with the text.
    TextBeforeAWildcard,
}

/// The segments of `shape` for `value`.
fn shaped(shape: Shape, value: String) -> Vec<PathSegment> {
    let p = || PathSegment::Static("p".into());
    match shape {
        Shape::Param => vec![p(), PathSegment::Param(value.into())],
        Shape::Wildcard => vec![p(), PathSegment::Splat(value.into())],
        Shape::LastText => vec![PathSegment::Static(value.into())],
        Shape::TextBeforeAParameter => vec![
            PathSegment::Static(value.into()),
            PathSegment::Param("id".into()),
        ],
        Shape::TextBeforeAWildcard => vec![
            PathSegment::Static(value.into()),
            PathSegment::Splat("rest".into()),
        ],
    }
}

/// The segments of `shape` for each character of [`characters`] at each
/// position, where a text holds the character in the canonical spelling of
/// a path ([`in_the_spelling`]).
fn table(shape: Shape) -> Vec<Vec<PathSegment>> {
    characters()
        .into_iter()
        .flat_map(|c| {
            Position::ALL.map(|at| match shape {
                Shape::Param | Shape::Wildcard => spelled(c, at),
                Shape::LastText | Shape::TextBeforeAParameter | Shape::TextBeforeAWildcard => {
                    around(&spelling_of(c), at)
                }
            })
        })
        .map(|value| shaped(shape, value))
        .collect()
}

/// The paths of `paths` for which `ResourceDef::new` panics on a pattern of
/// [`NtexPattern::patterns`] of [`NtexPattern::from_segments`], with those
/// patterns.
fn unread(paths: Vec<Vec<PathSegment>>) -> Vec<String> {
    paths
        .into_iter()
        .filter_map(|segments| {
            let patterns = patterns(segments.clone());
            (!patterns.iter().all(|pattern| read(pattern.as_str())))
                .then(|| format!("{segments:?}: {patterns:?}"))
        })
        .collect()
}

fn s(text: &str) -> PathSegment {
    PathSegment::Static(text.to_owned().into())
}

fn param(name: &str) -> PathSegment {
    PathSegment::Param(name.to_owned().into())
}

fn splat(name: &str) -> PathSegment {
    PathSegment::Splat(name.to_owned().into())
}

lets_expect! {
    expect(unread(paths)) as the_route_paths_whose_patterns_ntex_router_does_not_read {
        let paths = table(Shape::Param);

        to are_none_for_the_name_of_a_parameter { equal(Vec::<String>::new()) }

        when the_route_ends_with_a_wildcard {
            let paths = table(Shape::Wildcard);
            to are_none_for_its_name { equal(Vec::<String>::new()) }
        }
        when the_character_is_in_the_last_text_of_the_path {
            let paths = table(Shape::LastText);
            to are_none { equal(Vec::<String>::new()) }
        }
        when the_character_is_in_a_text_before_a_parameter {
            let paths = table(Shape::TextBeforeAParameter);
            to are_none { equal(Vec::<String>::new()) }
        }
        when the_character_is_in_a_text_before_a_wildcard {
            let paths = table(Shape::TextBeforeAWildcard);
            to are_none_for_the_pattern_and_its_alias { equal(Vec::<String>::new()) }
        }
        when the_path_has_other_forms {
            let paths = vec![
                vec![param("a-b"), param("c.d")],
                vec![param("post_id"), param("post-id")],
                (0..17).map(|n| param(&format!("p{n}"))).collect(),
                vec![s("p"), PathSegment::OptionalParam("a-b".into())],
                vec![s("a//b")],
                vec![s("a%7Bb")],
                vec![s("a*")],
                vec![s("a(*")],
                vec![s("a*"), s("/")],
                vec![s("a*"), PathSegment::Unit],
                vec![s("a*"), s("")],
                vec![s("a(*"), splat("rest")],
                vec![s("a%7B"), splat("rest")],
                vec![splat("any")],
                vec![PathSegment::Unit, splat("any")],
                vec![s("files"), splat("rest"), s("/")],
                vec![s("files"), splat("rest"), s("")],
                vec![splat("a"), s("b")],
                vec![splat("a"), splat("b")],
            ];
            to are_none { equal(Vec::<String>::new()) }
        }
    }
}

/// [`NtexPattern::patterns`] of [`NtexPattern::from_segments`] of
/// `segments`, none when it gives no patterns.
fn patterns(segments: Vec<PathSegment>) -> Vec<String> {
    NtexPattern::from_segments(&segments).map_or_else(|_| Vec::new(), |pattern| pattern.patterns())
}

/// Each of `expected` as a `String`.
fn owned(expected: &[&str]) -> Vec<String> {
    expected
        .iter()
        .map(|pattern| (*pattern).to_owned())
        .collect()
}

lets_expect! {
    expect(patterns(segments)) as the_patterns_of_a_route_path {
        let segments = vec![s("users"), param("id")];

        to write_a_parameter_in_braces_after_a_slash { equal(owned(&["/users/{id}"])) }

        when the_path_has_two_static_segments {
            let segments = vec![s("outer"), s("inner")];
            to separate_them_with_a_slash { equal(owned(&["/outer/inner"])) }
        }
        when a_static_segment_begins_with_a_slash {
            let segments = vec![s("/about")];
            to keep_that_slash_alone { equal(owned(&["/about"])) }
        }
        when the_path_ends_with_a_slash {
            let segments = vec![s("about"), s("/")];
            to keep_the_slash { equal(owned(&["/about/"])) }
        }
        when a_slash_stands_between_two_segments {
            let segments = vec![s("blog"), s("/"), s("post")];
            to leave_the_slash_out { equal(owned(&["/blog/post"])) }
            when the_segment_after_it_begins_with_a_slash {
                let segments = vec![s("blog"), s("/"), s("/post")];
                to leave_the_slash_out { equal(owned(&["/blog/post"])) }
            }
            when the_segment_after_it_is_a_parameter {
                let segments = vec![s("blog"), s("/"), param("id")];
                to leave_the_slash_out { equal(owned(&["/blog/{id}"])) }
            }
            when the_segment_after_it_is_a_wildcard {
                let segments = vec![s("blog"), s("/"), splat("rest")];
                to leave_it_out_of_the_tail_match_and_keep_it_in_the_path_before_it {
                    equal(owned(&["/blog/{rest}*", "/blog/"]))
                }
            }
            when the_segment_after_it_is_another_slash {
                let segments = vec![s("blog"), s("/"), s("/")];
                to write_one_trailing_slash { equal(owned(&["/blog/"])) }
            }
            when the_segment_after_it_is_an_empty_static_segment {
                let segments = vec![s("blog"), s("/"), s("")];
                to keep_the_trailing_slash { equal(owned(&["/blog/"])) }
            }
            when a_unit_segment_follows_it {
                let segments = vec![s("blog"), s("/"), PathSegment::Unit];
                to keep_the_trailing_slash { equal(owned(&["/blog/"])) }
            }
        }
        when the_path_begins_with_a_slash_segment {
            let segments = vec![s("/"), s("post")];
            to leave_the_slash_out { equal(owned(&["/post"])) }
            when a_wildcard_follows_it {
                let segments = vec![s("/"), splat("rest")];
                to are_a_tail_match_alone { equal(owned(&["/{rest}*"])) }
            }
        }
        when the_path_is_empty {
            let segments = Vec::<PathSegment>::new();
            to are_the_root { equal(owned(&["/"])) }
        }
        when the_path_is_an_empty_static_segment {
            let segments = vec![s("")];
            to are_the_root { equal(owned(&["/"])) }
        }
        when a_unit_segment_stands_between_two_segments {
            let segments = vec![s("a"), PathSegment::Unit, param("id")];
            to leave_no_trace_of_it { equal(owned(&["/a/{id}"])) }
        }
        when an_empty_static_segment_comes_before_a_parameter {
            let segments = vec![s(""), param("id")];
            to add_no_slash_for_it { equal(owned(&["/{id}"])) }
        }
        when the_name_of_the_parameter_is_alphabetic_outside_ascii {
            let segments = vec![param("имя")];
            to keep_the_name { equal(owned(&["/{имя}"])) }
        }
        when the_name_of_the_parameter_holds_a_dash {
            let segments = vec![param("post-id")];
            to replace_it_with_an_underscore { equal(owned(&["/{post_id}"])) }
        }
        when the_name_of_the_parameter_holds_a_combining_accent {
            let segments = vec![param("e\u{301}")];
            to replace_it_with_an_underscore { equal(owned(&["/{e_}"])) }
        }
        when the_name_of_the_parameter_begins_with_a_digit_outside_ascii {
            let segments = vec![param("٣a")];
            to put_an_underscore_before_it { equal(owned(&["/{_٣a}"])) }
        }
        when the_optional_parameter_was_not_expanded {
            let segments = vec![s("users"), PathSegment::OptionalParam("id".into())];
            to write_it_as_a_parameter { equal(owned(&["/users/{id}"])) }
        }
        when a_static_text_holds_a_closing_brace_a_colon_or_an_inner_star {
            let segments = vec![s("a%7Db"), s("a:b"), s("a*b")];
            to keep_the_texts { equal(owned(&["/a}b/a:b/a*b"])) }
        }
        when a_static_text_ends_with_a_star_before_a_slash {
            let segments = vec![s("a*"), s("/")];
            to keep_the_text { equal(owned(&["/a*/"])) }
        }
        when a_static_text_ends_with_a_star_before_a_parameter {
            let segments = vec![s("a*"), param("id")];
            to keep_the_text { equal(owned(&["/a*/{id}"])) }
        }
        when a_static_text_ends_the_path_with_a_star {
            let segments = vec![s("%C3%A9*")];
            to match_the_text_with_a_regex { equal(owned(&["/{_:é\\x2A}"])) }
            when an_empty_static_segment_follows {
                let segments = vec![s("%C3%A9*"), s("")];
                to match_the_text_with_a_regex { equal(owned(&["/{_:é\\x2A}"])) }
            }
            when a_unit_segment_follows {
                let segments = vec![s("%C3%A9*"), PathSegment::Unit];
                to match_the_text_with_a_regex { equal(owned(&["/{_:é\\x2A}"])) }
            }
        }
        when a_static_text_holds_an_opening_brace {
            let segments = vec![s("a%7Bb"), s("c")];
            to match_the_text_with_a_regex { equal(owned(&["/{_:a\\x7Bb}/c"])) }
        }
        when two_parameters_have_the_same_name {
            let segments = vec![param("id"), param("id")];
            to add_an_underscore_to_the_second_name { equal(owned(&["/{id}/{id_}"])) }
        }
        when the_names_of_two_parameters_are_the_same_once_written {
            let segments = vec![param("a-b"), param("a_b")];
            to add_an_underscore_to_the_second_name { equal(owned(&["/{a_b}/{a_b_}"])) }
            when a_third_parameter_has_the_name_given_to_the_second {
                let segments = vec![param("a-b"), param("a_b"), param("a_b_")];
                to add_underscores_until_its_name_is_free { equal(owned(&["/{a_b}/{a_b_}/{a_b__}"])) }
            }
        }
        when two_static_texts_hold_an_opening_brace {
            let segments = vec![s("a%7Bb"), s("c%7Bd")];
            to name_the_second_regex_with_two_underscores {
                equal(owned(&["/{_:a\\x7Bb}/{__:c\\x7Bd}"]))
            }
        }
        when a_parameter_named_with_an_underscore_follows_a_static_text_with_an_opening_brace {
            let segments = vec![s("a%7Bb"), param("_")];
            to add_an_underscore_to_the_name_of_the_parameter { equal(owned(&["/{_:a\\x7Bb}/{__}"])) }
        }
        when two_static_texts_are_not_utf8_once_percent_decoded {
            let segments = vec![s("m%FE"), s("n%FF")];
            to are_none { equal(Vec::<String>::new()) }
        }
        when the_path_ends_with_a_wildcard {
            let segments = vec![s("files"), splat("any")];
            to are_a_tail_match_and_the_path_before_it { equal(owned(&["/files/{any}*", "/files"])) }
            when the_wildcard_is_the_whole_path {
                let segments = vec![splat("any")];
                to are_a_tail_match_alone { equal(owned(&["/{any}*"])) }
            }
            when a_unit_segment_comes_before_it {
                let segments = vec![PathSegment::Unit, splat("any")];
                to are_a_tail_match_alone { equal(owned(&["/{any}*"])) }
            }
            when an_empty_static_segment_follows_it {
                let segments = vec![s("files"), splat("rest"), s("")];
                to are_a_tail_match_and_the_path_before_it { equal(owned(&["/files/{rest}*", "/files"])) }
            }
            when the_text_before_it_ends_with_a_star {
                let segments = vec![s("a*"), splat("rest")];
                to match_that_text_with_a_regex_in_the_path_before_it {
                    equal(owned(&["/a*/{rest}*", "/{_:a\\x2A}"]))
                }
            }
            when the_wildcard_is_named_as_a_regex_before_it {
                let segments = vec![s("a%7Bb"), s("c*"), splat("_")];
                to give_new_names_in_each_pattern_apart {
                    equal(owned(&["/{_:a\\x7Bb}/c*/{__}*", "/{_:a\\x7Bb}/{__:c\\x2A}"]))
                }
            }
        }
        when a_slash_follows_the_wildcard {
            let segments = vec![s("files"), splat("rest"), s("/")];
            to are_none { equal(Vec::<String>::new()) }
        }
        when a_static_segment_with_text_follows_the_wildcard {
            let segments = vec![s("files"), splat("rest"), s("edit")];
            to are_none { equal(Vec::<String>::new()) }
        }
        when a_parameter_follows_the_wildcard {
            let segments = vec![s("files"), splat("rest"), param("id")];
            to are_none { equal(Vec::<String>::new()) }
        }
        when another_wildcard_follows_the_wildcard {
            let segments = vec![s("files"), splat("a"), splat("b")];
            to are_the_first_as_a_tail_match_and_the_path_before_it { equal(owned(&["/files/{a}*", "/files"])) }
        }
    }
}

/// The segments of the route paths of [`repeated_names`], each with the text
/// that it takes in a request path: static texts with no part, one part and
/// two parts that hold `{`, and one that ends with `*`; parameters whose
/// names are written alike, or as the name of such a part; and wildcards.
fn named_segments() -> Vec<(PathSegment, &'static str)> {
    vec![
        (s("a"), "a"),
        (s("b%7Bc"), "b{c"),
        (s("d%7Be/f%7Bg"), "d{e/f{g"),
        (s("h*"), "h*"),
        (param(""), "v"),
        (param("_"), "v"),
        (param("__"), "v"),
        (param("a-b"), "v"),
        (param("a_b"), "v"),
        (param("a_b_"), "v"),
        (splat(""), "v/w"),
        (splat("a-b"), "v/w"),
    ]
}

/// Each sequence of one to `length` segments of [`named_segments`].
fn named_paths(length: usize) -> Vec<Vec<(PathSegment, &'static str)>> {
    let mut paths = Vec::new();
    let mut last = vec![Vec::new()];
    for _ in 0..length {
        last = last
            .iter()
            .flat_map(|path: &Vec<(PathSegment, &'static str)>| {
                named_segments().into_iter().map(move |segment| {
                    let mut longer = path.clone();
                    longer.push(segment);
                    longer
                })
            })
            .collect();
        paths.extend(last.iter().cloned());
    }
    paths
}

/// The request path of the texts of `segments` up to their first wildcard,
/// that wildcard included.
fn request_path(segments: &[(PathSegment, &'static str)]) -> String {
    let end = segments
        .iter()
        .position(|(segment, _)| matches!(segment, PathSegment::Splat(_)))
        .map_or(segments.len(), |at| at + 1);
    let texts: Vec<&str> = segments[..end].iter().map(|(_, text)| *text).collect();
    format!("/{}", texts.join("/"))
}

/// For each path of `paths` and each pattern of [`NtexPattern::patterns`] of
/// [`NtexPattern::from_segments`] of it, the panic of `ResourceDef::new` on
/// the pattern, or a router of that pattern alone that does not take the
/// [`request_path`] of the segments of the pattern, or takes it with names
/// that are not pairwise different; and each path that has no patterns for
/// another reason than a segment after its wildcard. The segments of the
/// alias are those before the wildcard.
fn repeated_names(paths: Vec<Vec<(PathSegment, &'static str)>>) -> Vec<String> {
    let mut found = Vec::new();
    for path in paths {
        let segments: Vec<PathSegment> = path.iter().map(|(segment, _)| segment.clone()).collect();
        let pattern = match NtexPattern::from_segments(&segments) {
            Ok(pattern) => pattern,
            Err(NoListing::AfterWildcard) => continue,
            Err(refused) => {
                found.push(format!("{segments:?}: {refused}"));
                continue;
            }
        };
        let before = path
            .iter()
            .position(|(segment, _)| matches!(segment, PathSegment::Splat(_)))
            .unwrap_or(path.len());
        let requests = [request_path(&path), request_path(&path[..before])];
        for (pattern, request) in pattern.patterns().into_iter().zip(requests) {
            let read = crate::tests::support::panics::quiet(|| {
                std::panic::catch_unwind(|| ntex::router::ResourceDef::new(pattern.as_str()))
            });
            let Ok(definition) = read else {
                found.push(format!(
                    "{segments:?}: ResourceDef::new panics on {pattern:?}"
                ));
                continue;
            };
            let mut router = ntex::router::Router::<()>::builder();
            router.resource(definition, ());
            let router = router.build();
            let mut matched = ntex::router::Path::new(request.as_str());
            if router.recognize(&mut matched).is_none() {
                found.push(format!(
                    "{segments:?}: {pattern:?} does not take {request:?}"
                ));
                continue;
            }
            let names: Vec<&str> = matched.iter().map(|(name, _)| name).collect();
            if !distinct(&names) {
                found.push(format!(
                    "{segments:?}: {pattern:?} gives the parameters {names:?}"
                ));
            }
        }
    }
    found
}

/// Whether the names of `names` are pairwise different.
fn distinct(names: &[&str]) -> bool {
    names.iter().collect::<HashSet<_>>().len() == names.len()
}

lets_expect! {
    expect(repeated_names(named_paths(3))) as the_names_of_the_parameters_of_the_patterns_of_a_route_path {
        to differ_from_each_other_in_each_pattern { equal(Vec::<String>::new()) }
    }
}

/// A segment of the route paths of [`disagreements`].
pub(crate) type Segment = Arc<dyn PossibleRouteMatch + Send + Sync>;

/// The segments before the wildcard of a route of [`disagreements`] other
/// than those of [`slash_parents`]: none, a static segment, a parameter and
/// an optional parameter.
pub(crate) fn prefixes() -> Vec<Segment> {
    vec![
        Arc::new(()),
        Arc::new(StaticSegment("a")),
        Arc::new(ParamSegment("x")),
        Arc::new(OptionalParamSegment("o")),
    ]
}

/// Paths that end with the static segment `/`, as `path!` writes a path that
/// ends with `/`: the segment `/` alone, after a static segment and after a
/// parameter.
pub(crate) fn slash_parents() -> Vec<Segment> {
    vec![
        Arc::new(StaticSegment("/")),
        Arc::new((StaticSegment("a"), StaticSegment("/"))),
        Arc::new((ParamSegment("x"), StaticSegment("/"))),
    ]
}

/// The segments after the wildcard of a route of [`disagreements`].
fn followers() -> Vec<Segment> {
    vec![
        Arc::new(StaticSegment("b")),
        Arc::new(StaticSegment("")),
        Arc::new(StaticSegment("/")),
        Arc::new(ParamSegment("y")),
        Arc::new(OptionalParamSegment("z")),
        Arc::new(WildcardSegment("v")),
        Arc::new(()),
    ]
}

/// Each sequence of at most two of [`followers`], as a pair padded with `()`.
pub(crate) fn sequences() -> Vec<(Segment, Segment)> {
    let unit = || Arc::new(()) as Segment;
    let pairs = followers().into_iter().flat_map(|first| {
        followers()
            .into_iter()
            .map(move |second| (first.clone(), second))
    });
    std::iter::once((unit(), unit()))
        .chain(followers().into_iter().map(|first| (first, unit())))
        .chain(pairs)
        .collect()
}

/// `/` and each path of one to four segments of `a`, `b` and `k`, with and
/// without a trailing slash.
pub(crate) fn request_paths() -> Vec<String> {
    let mut paths = vec![String::new()];
    let mut all = vec!["/".to_owned()];
    for _ in 0..4 {
        paths = paths
            .iter()
            .flat_map(|path| ["a", "b", "k"].map(|segment| format!("{path}/{segment}")))
            .collect();
        all.extend(
            paths
                .iter()
                .flat_map(|path| [path.clone(), format!("{path}/")]),
        );
    }
    all
}

/// How a route of [`disagreements`] holds its segments.
#[derive(Clone, Copy, Debug)]
enum Nesting {
    /// One route holds the prefix, the wildcard and the segments after it.
    OneRoute,
    /// A parent route holds the prefix, and its child the wildcard and the
    /// segments after it.
    ParentHoldsThePrefix,
    /// A parent route holds the prefix and the wildcard, and its child the
    /// segments after it.
    ParentHoldsTheWildcard,
    /// A parent route holds the prefix, the wildcard and the first segment
    /// after it, and its child the second one.
    ParentHoldsTheFirstSegmentAfterTheWildcard,
}

/// The paths of the routes that `routes` generates, and a router of
/// ntex-router with a resource at each pattern of the listings that
/// [`ListedRoute::of`] gives them.
fn listing_router<C: MatchNestedRoutes>(
    routes: &RouteDefs<C>,
) -> (Vec<Vec<PathSegment>>, ntex::router::Router<()>) {
    let (_, generated) = routes.generate_routes();
    let segments = generated
        .into_iter()
        .map(|route| route.segments)
        .collect::<Vec<_>>();
    let mut router = ntex::router::Router::<()>::builder();
    for listed in segments
        .iter()
        .filter_map(|segments| ListedRoute::of(RouteListing::from_path(segments.clone())).ok())
    {
        for pattern in listed.patterns() {
            router.resource(ntex::router::ResourceDef::new(pattern.patterns()), ());
        }
    }
    (segments, router.build())
}

/// Whether the Leptos router matches `routes` at `path`, or `None` when it
/// panics there.
///
/// `leptos_router` 0.8.15 counts a static segment `/` as matched text
/// without taking it from the path, and panics where the matched texts of
/// the segments of one route are longer than the path.
fn matched_by<C: MatchNestedRoutes>(routes: &RouteDefs<C>, path: &str) -> Option<bool> {
    crate::tests::support::panics::quiet(|| {
        std::panic::catch_unwind(AssertUnwindSafe(|| routes.match_route(path).is_some()))
    })
    .ok()
}

/// Each path of `paths` at which the Leptos router matches `routes` and no
/// pattern of [`listing_patterns`] of the routes that `routes` generates
/// takes it in ntex-router, or such a pattern takes it and the Leptos router
/// does not match it; a path at which the Leptos router panics
/// ([`matched_by`]) is left out.
fn disagreements_of<C: MatchNestedRoutes>(routes: RouteDefs<C>, paths: &[String]) -> Vec<String> {
    let (segments, router) = listing_router(&routes);
    paths
        .iter()
        .filter_map(|path| {
            let matched = matched_by(&routes, path)?;
            let taken = router
                .recognize(&mut ntex::router::Path::new(path.as_str()))
                .is_some();
            (matched != taken).then(|| {
                format!(
                    "{segments:?} {path}: the Leptos router matches it: {matched}, a pattern \
                     takes it: {taken}"
                )
            })
        })
        .collect()
}

/// [`disagreements_of`] of [`request_paths`] for each route of a prefix of
/// [`prefixes`] or [`slash_parents`], a wildcard and a sequence of
/// [`sequences`], held as `nesting` says.
///
/// A parent route with an optional segment is left out: where its child does
/// not match the rest of the path, the Leptos router matches the child again
/// against the whole path, and the segments that such a route generates are
/// those of one route that it can match at other paths
/// ([`optional_parent_directions`]).
fn disagreements(nesting: Nesting) -> Vec<String> {
    let paths = request_paths();
    let wildcard = || Arc::new(WildcardSegment("w")) as Segment;
    prefixes()
        .into_iter()
        .chain(slash_parents())
        .flat_map(|prefix| {
            sequences()
                .into_iter()
                .map(move |after| (prefix.clone(), after))
        })
        .flat_map(|(prefix, (first, second))| match nesting {
            Nesting::OneRoute => disagreements_of(
                RouteDefs::new(NestedRoute::new((prefix, wildcard(), first, second), ())),
                &paths,
            ),
            Nesting::ParentHoldsThePrefix if prefix.optional() => Vec::new(),
            Nesting::ParentHoldsThePrefix => disagreements_of(
                RouteDefs::new(
                    NestedRoute::new(prefix, ())
                        .child(NestedRoute::new((wildcard(), first, second), ())),
                ),
                &paths,
            ),
            Nesting::ParentHoldsTheWildcard if (prefix.clone(), wildcard()).optional() => {
                Vec::new()
            }
            Nesting::ParentHoldsTheWildcard => disagreements_of(
                RouteDefs::new(
                    NestedRoute::new((prefix, wildcard()), ())
                        .child(NestedRoute::new((first, second), ())),
                ),
                &paths,
            ),
            Nesting::ParentHoldsTheFirstSegmentAfterTheWildcard
                if (prefix.clone(), wildcard(), first.clone()).optional() =>
            {
                Vec::new()
            }
            Nesting::ParentHoldsTheFirstSegmentAfterTheWildcard => disagreements_of(
                RouteDefs::new(
                    NestedRoute::new((prefix, wildcard(), first), ())
                        .child(NestedRoute::new(second, ())),
                ),
                &paths,
            ),
        })
        .collect()
}

lets_expect! {
    expect(disagreements(nesting)) as the_request_paths_that_the_patterns_of_a_route_with_a_wildcard_take {
        let nesting = Nesting::OneRoute;

        to are_the_paths_that_the_leptos_router_matches { equal(Vec::<String>::new()) }

        when a_parent_route_holds_the_segments_before_the_wildcard_and_its_child_the_wildcard_and_the_segments_after_it {
            let nesting = Nesting::ParentHoldsThePrefix;
            to are_the_paths_that_the_leptos_router_matches { equal(Vec::<String>::new()) }
        }
        when a_parent_route_ends_with_the_wildcard_and_its_child_holds_the_segments_after_it {
            let nesting = Nesting::ParentHoldsTheWildcard;
            to are_the_paths_that_the_leptos_router_matches { equal(Vec::<String>::new()) }
        }
        when a_parent_route_ends_with_the_first_segment_after_the_wildcard_and_its_child_holds_the_second_one {
            let nesting = Nesting::ParentHoldsTheFirstSegmentAfterTheWildcard;
            to are_the_paths_that_the_leptos_router_matches { equal(Vec::<String>::new()) }
        }
    }
}

/// How a route of [`slash_disagreements`] holds its segments.
#[derive(Clone, Copy, Debug)]
enum SlashCut {
    /// One route holds all of them.
    OneRoute,
    /// A parent route holds the path of [`slash_parents`], and its child
    /// the segments after it.
    ParentEndsWithTheSlash,
    /// A parent route holds the path of [`slash_parents`] and the first
    /// segment after it, and its child the second one.
    ParentHoldsTheFirstSegmentAfterTheSlash,
}

/// [`request_paths`], then each of them with one of its `/` doubled.
fn paths_with_a_doubled_slash() -> Vec<String> {
    let mut paths = request_paths();
    let doubled: Vec<String> = paths
        .iter()
        .flat_map(|path| {
            path.match_indices('/')
                .map(move |(at, _)| format!("{}/{}", &path[..at], &path[at..]))
        })
        .collect();
    paths.extend(doubled);
    paths
}

/// Each path of `paths` that a pattern of [`listing_patterns`] of the routes
/// that `routes` generates takes in ntex-router and at which the Leptos
/// router does not match `routes`, or at which the Leptos router matches
/// `routes` and no such pattern takes it, unless the path ends with a `/`
/// after a segment and the Leptos router also matches it without that `/`.
/// A path is left out when the Leptos router panics at it, or at it without
/// that `/` ([`matched_by`]).
fn strict_disagreements_of<C: MatchNestedRoutes>(
    routes: RouteDefs<C>,
    paths: &[String],
) -> Vec<String> {
    let (segments, router) = listing_router(&routes);
    paths
        .iter()
        .filter_map(|path| {
            let matched = matched_by(&routes, path)?;
            let taken = router
                .recognize(&mut ntex::router::Path::new(path.as_str()))
                .is_some();
            let lenient = match path.strip_suffix('/') {
                Some(shorter) if !shorter.is_empty() => matched_by(&routes, shorter)?,
                _ => false,
            };
            ((taken && !matched) || (matched && !taken && !lenient)).then(|| {
                format!(
                    "{segments:?} {path}: the Leptos router matches it: {matched}, a pattern \
                     takes it: {taken}"
                )
            })
        })
        .collect()
}

/// [`strict_disagreements_of`] of [`paths_with_a_doubled_slash`] for each
/// route of a path of [`slash_parents`] and a sequence of [`sequences`],
/// held as `cut` says; a parent route with an optional segment is left out,
/// as in [`disagreements`].
fn slash_disagreements(cut: SlashCut) -> Vec<String> {
    let paths = paths_with_a_doubled_slash();
    slash_parents()
        .into_iter()
        .flat_map(|parent| {
            sequences()
                .into_iter()
                .map(move |after| (parent.clone(), after))
        })
        .flat_map(|(parent, (first, second))| match cut {
            SlashCut::OneRoute => strict_disagreements_of(
                RouteDefs::new(NestedRoute::new((parent, first, second), ())),
                &paths,
            ),
            SlashCut::ParentEndsWithTheSlash => strict_disagreements_of(
                RouteDefs::new(
                    NestedRoute::new(parent, ()).child(NestedRoute::new((first, second), ())),
                ),
                &paths,
            ),
            SlashCut::ParentHoldsTheFirstSegmentAfterTheSlash
                if (parent.clone(), first.clone()).optional() =>
            {
                Vec::new()
            }
            SlashCut::ParentHoldsTheFirstSegmentAfterTheSlash => strict_disagreements_of(
                RouteDefs::new(
                    NestedRoute::new((parent, first), ()).child(NestedRoute::new(second, ())),
                ),
                &paths,
            ),
        })
        .collect()
}

lets_expect! {
    expect(slash_disagreements(cut)) as the_request_paths_that_the_patterns_of_a_route_with_a_slash_segment_take {
        let cut = SlashCut::OneRoute;

        to are_the_paths_that_the_leptos_router_matches { equal(Vec::<String>::new()) }

        when a_parent_route_ends_with_the_slash_and_its_child_holds_the_segments_after_it {
            let cut = SlashCut::ParentEndsWithTheSlash;
            to are_the_paths_that_the_leptos_router_matches { equal(Vec::<String>::new()) }
        }
        when a_parent_route_ends_with_the_first_segment_after_the_slash_and_its_child_holds_the_second_one {
            let cut = SlashCut::ParentHoldsTheFirstSegmentAfterTheSlash;
            to are_the_paths_that_the_leptos_router_matches { equal(Vec::<String>::new()) }
        }
    }
}

/// A way in which the patterns of the listings of a route and the Leptos
/// router disagree on a request path.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Direction {
    /// The Leptos router matches the route, and no pattern takes the path.
    OnlyTheRouter,
    /// A pattern takes the path, and the Leptos router does not match the
    /// route.
    OnlyAPattern,
}

/// The directions in which the patterns of [`listing_router`] of `routes`
/// and the Leptos router disagree on the paths of `paths`; a path at which
/// the Leptos router panics is left out.
fn directions_of<C: MatchNestedRoutes>(
    routes: RouteDefs<C>,
    paths: &[String],
) -> BTreeSet<Direction> {
    let (_, router) = listing_router(&routes);
    paths
        .iter()
        .filter_map(|path| {
            let matched = crate::tests::support::panics::quiet(|| {
                std::panic::catch_unwind(AssertUnwindSafe(|| routes.match_route(path).is_some()))
            })
            .ok()?;
            let taken = router
                .recognize(&mut ntex::router::Path::new(path.as_str()))
                .is_some();
            match (matched, taken) {
                (true, false) => Some(Direction::OnlyTheRouter),
                (false, true) => Some(Direction::OnlyAPattern),
                _ => None,
            }
        })
        .collect()
}

/// How a route of [`optional_parent_directions`] holds its segments.
#[derive(Clone, Copy, Debug)]
enum OptionalCut {
    /// One route holds all of them.
    OneRoute,
    /// A parent route holds the optional parameter and the segments around
    /// it, and its child the last segment.
    ParentHoldsTheOptionalParameter,
}

/// The segments around the optional parameter of a route of
/// [`optional_parent_directions`]: none, a static segment, a parameter and a
/// wildcard.
fn neighbours() -> Vec<Segment> {
    vec![
        Arc::new(()),
        Arc::new(StaticSegment("a")),
        Arc::new(ParamSegment("x")),
        Arc::new(WildcardSegment("w")),
    ]
}

/// The last segment of a route of [`optional_parent_directions`].
fn last_segments() -> Vec<Segment> {
    vec![
        Arc::new(StaticSegment("b")),
        Arc::new(ParamSegment("y")),
        Arc::new(WildcardSegment("v")),
    ]
}

/// The paths of [`request_paths`] other than those with a trailing slash
/// after a segment: the Leptos router matches the route `(a, b)` at
/// `/a/b/`, which its pattern does not take.
fn paths_without_a_trailing_slash() -> Vec<String> {
    request_paths()
        .into_iter()
        .filter(|path| path == "/" || !path.ends_with('/'))
        .collect()
}

/// [`directions_of`] of [`paths_without_a_trailing_slash`] for each route
/// of a segment of [`neighbours`], the optional parameter `o`, a segment of
/// [`neighbours`] and a segment of [`last_segments`], held as `cut` says.
///
/// A route holds one optional parameter: with two, the listings of one
/// route can take a path at which the Leptos router does not match it
/// ([`several_optional_directions`]).
fn optional_parent_directions(cut: OptionalCut) -> BTreeSet<Direction> {
    let paths = paths_without_a_trailing_slash();
    let optional = || Arc::new(OptionalParamSegment("o")) as Segment;
    neighbours()
        .into_iter()
        .flat_map(|before| {
            neighbours()
                .into_iter()
                .map(move |after| (before.clone(), after))
        })
        .flat_map(|(before, after)| {
            last_segments()
                .into_iter()
                .map(move |last| (before.clone(), after.clone(), last))
        })
        .flat_map(|(before, after, last)| match cut {
            OptionalCut::OneRoute => directions_of(
                RouteDefs::new(NestedRoute::new((before, optional(), after, last), ())),
                &paths,
            ),
            OptionalCut::ParentHoldsTheOptionalParameter => directions_of(
                RouteDefs::new(
                    NestedRoute::new((before, optional(), after), ())
                        .child(NestedRoute::new(last, ())),
                ),
                &paths,
            ),
        })
        .collect()
}

lets_expect! {
    expect(optional_parent_directions(cut)) as the_disagreements_of_the_patterns_of_a_route_with_an_optional_parameter_and_the_leptos_router {
        let cut = OptionalCut::OneRoute;

        to are_none { equal(BTreeSet::<Direction>::new()) }

        when a_parent_route_holds_the_optional_parameter_and_the_segments_before_its_child {
            let cut = OptionalCut::ParentHoldsTheOptionalParameter;
            to are_in_both_directions {
                equal(BTreeSet::from([Direction::OnlyTheRouter, Direction::OnlyAPattern]))
            }
        }
    }
}

/// A segment of a route of [`several_optional_routes`] before its
/// wildcard.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    StaticA,
    StaticB,
    Parameter,
    OptionalParameter,
}

/// The segment of `kind` at `position` of a route of
/// [`several_optional_routes`]; a parameter is named by its position.
fn segment_of(kind: Kind, position: usize) -> Segment {
    const PARAMETERS: [&str; 4] = ["x0", "x1", "x2", "x3"];
    const OPTIONALS: [&str; 4] = ["o0", "o1", "o2", "o3"];
    match kind {
        Kind::StaticA => Arc::new(StaticSegment("a")),
        Kind::StaticB => Arc::new(StaticSegment("b")),
        Kind::Parameter => Arc::new(ParamSegment(PARAMETERS[position])),
        Kind::OptionalParameter => Arc::new(OptionalParamSegment(OPTIONALS[position])),
    }
}

/// Each sequence of two to four segments of [`Kind`] with at least two
/// optional parameters, then each of them followed by a wildcard.
fn several_optional_routes() -> Vec<Vec<Segment>> {
    let kinds = [
        Kind::StaticA,
        Kind::StaticB,
        Kind::Parameter,
        Kind::OptionalParameter,
    ];
    let mut sequences: Vec<Vec<Kind>> = vec![Vec::new()];
    let mut routes = Vec::new();
    for _ in 0..4 {
        sequences = sequences
            .iter()
            .flat_map(|sequence| kinds.map(|kind| sequence.iter().copied().chain([kind]).collect()))
            .collect();
        routes.extend(
            sequences
                .iter()
                .filter(|sequence| {
                    sequence
                        .iter()
                        .filter(|&&kind| kind == Kind::OptionalParameter)
                        .count()
                        >= 2
                })
                .map(|sequence| {
                    sequence
                        .iter()
                        .enumerate()
                        .map(|(position, &kind)| segment_of(kind, position))
                        .collect::<Vec<_>>()
                }),
        );
    }
    routes
        .into_iter()
        .flat_map(|route| {
            let wildcard = route
                .iter()
                .cloned()
                .chain([Arc::new(WildcardSegment("w")) as Segment])
                .collect();
            [route, wildcard]
        })
        .collect()
}

/// `segments`, at most five of them, padded with `()` to five.
fn five(segments: &[Segment]) -> (Segment, Segment, Segment, Segment, Segment) {
    let at = |index: usize| segments.get(index).cloned().unwrap_or_else(|| Arc::new(()));
    assert!(segments.len() <= 5, "a route has at most five segments");
    (at(0), at(1), at(2), at(3), at(4))
}

/// How a route of [`several_optional_directions`] holds its segments.
#[derive(Clone, Copy, Debug)]
enum SeveralOptionalsCut {
    /// One route holds all of them.
    OneRoute,
    /// A parent route holds the first segments, each an optional parameter,
    /// and its child the others; each such cut is taken.
    ParentHoldsOnlyOptionalParameters,
}

/// [`directions_of`] of [`paths_without_a_trailing_slash`] for each route
/// of [`several_optional_routes`], held as `cut` says.
fn several_optional_directions(cut: SeveralOptionalsCut) -> BTreeSet<Direction> {
    let paths = paths_without_a_trailing_slash();
    several_optional_routes()
        .into_iter()
        .flat_map(|segments| match cut {
            SeveralOptionalsCut::OneRoute => vec![directions_of(
                RouteDefs::new(NestedRoute::new(five(&segments), ())),
                &paths,
            )],
            SeveralOptionalsCut::ParentHoldsOnlyOptionalParameters => (1..segments.len())
                .take_while(|&cut| segments[cut - 1].optional())
                .map(|cut| {
                    directions_of(
                        RouteDefs::new(
                            NestedRoute::new(five(&segments[..cut]), ())
                                .child(NestedRoute::new(five(&segments[cut..]), ())),
                        ),
                        &paths,
                    )
                })
                .collect(),
        })
        .flatten()
        .collect()
}

lets_expect! {
    expect(several_optional_directions(cut)) as the_disagreements_of_the_patterns_of_a_route_with_several_optional_parameters_and_the_leptos_router {
        let cut = SeveralOptionalsCut::OneRoute;

        to are_only_paths_that_a_pattern_takes_and_the_leptos_router_does_not_match {
            equal(BTreeSet::from([Direction::OnlyAPattern]))
        }

        when a_parent_route_holds_only_optional_parameters_and_its_child_the_other_segments {
            let cut = SeveralOptionalsCut::ParentHoldsOnlyOptionalParameters;
            to are_only_paths_that_a_pattern_takes_and_the_leptos_router_does_not_match {
                equal(BTreeSet::from([Direction::OnlyAPattern]))
            }
        }
    }
}

/// The patterns of the route `/files/*rest` without the patterns that
/// `claimed` holds.
fn unclaimed(claimed: &[&str]) -> Vec<String> {
    let claimed: HashSet<&str> = claimed.iter().copied().collect();
    NtexPattern::from_segments(&[s("files"), splat("rest")])
        .expect("a route that ends with a wildcard has patterns")
        .unclaimed(&claimed)
        .patterns()
}

lets_expect! {
    expect(unclaimed(claimed)) as the_patterns_of_a_wildcard_beside_the_patterns_of_other_listings {
        let claimed: &[&str] = &["/other"];

        to keep_the_path_before_the_wildcard { equal(owned(&["/files/{rest}*", "/files"])) }

        when another_listing_names_the_path_before_the_wildcard {
            let claimed: &[&str] = &["/files"];
            to leave_it_out { equal(owned(&["/files/{rest}*"])) }
        }
        when another_listing_names_the_wildcard_itself {
            let claimed: &[&str] = &["/files/{rest}*"];
            to keep_both { equal(owned(&["/files/{rest}*", "/files"])) }
        }
    }
}

/// Where [`literal_texts`] writes the text of a character.
#[derive(Clone, Copy, Debug)]
enum Place {
    /// `/<text>`.
    Alone,
    /// `/p/<text>`.
    AfterASegment,
    /// `/<text>/p`.
    BeforeASegment,
    /// `/<text>/`.
    BeforeATrailingSlash,
    /// `<text>`, without a `/` before it.
    WithoutALeadingSlash,
}

/// The path of `place` for each character of [`characters`] at each
/// position ([`spelled`]).
fn literal_texts(place: Place) -> Vec<String> {
    characters()
        .into_iter()
        .flat_map(|c| Position::ALL.map(|at| spelled(c, at)))
        .map(|text| placed(place, text))
        .collect()
}

/// The path of `place` for `text`.
fn placed(place: Place, text: String) -> String {
    match place {
        Place::Alone => format!("/{text}"),
        Place::AfterASegment => format!("/p/{text}"),
        Place::BeforeASegment => format!("/{text}/p"),
        Place::BeforeATrailingSlash => format!("/{text}/"),
        Place::WithoutALeadingSlash => text,
    }
}

/// The request paths of [`misread_literals`] around `path`: `path`, `path`
/// with `x` or `/` or `/x` after it, `path` without its last character,
/// with `x` in place of its last character and in place of the character
/// after its leading `/`, and three paths of other segments.
fn probes(path: &str) -> Vec<String> {
    let mut probes = vec![
        path.to_owned(),
        format!("{path}x"),
        format!("{path}/"),
        format!("{path}/x"),
        "/p/x".to_owned(),
        "/x/p".to_owned(),
        "/".to_owned(),
    ];
    if let Some((last, _)) = path.char_indices().last() {
        probes.push(path[..last].to_owned());
        probes.push(format!("{}x", &path[..last]));
    }
    if let Some(rest) = path.strip_prefix('/')
        && let Some(first) = rest.chars().next()
    {
        probes.push(format!("/x{}", &rest[first.len_utf8()..]));
    }
    probes
}

/// For each text of `texts`, the panic of `ResourceDef::new` of ntex-router
/// on the patterns of [`NtexPattern::literal`] of it, or each probe of
/// [`probes`] around the path of the text at which a router of those
/// patterns alone disagrees with the equality of the probe and that path.
/// The path of a text is the text when it is empty or begins with `/`, and
/// the text after a `/` otherwise. `Path<&str>` of ntex-router takes a
/// probe as it is, without percent-decoding. The probe that is the path
/// also disagrees when its match has two parameters of the same name, a
/// parameter whose name holds a character other than `_`, or a number of
/// parameters other than that of the parts that the `/` of the path divide
/// it into and that hold `{`, or that end the path and end with `*`.
fn misread_literals(texts: Vec<String>) -> Vec<String> {
    texts
        .into_iter()
        .flat_map(|text| {
            let patterns = NtexPattern::literal(&text).patterns();
            let read = crate::tests::support::panics::quiet(|| {
                std::panic::catch_unwind(|| ntex::router::ResourceDef::new(patterns.clone()))
            });
            let Ok(definition) = read else {
                return vec![format!("{text:?}: ResourceDef::new panics on {patterns:?}")];
            };
            let path = if text.is_empty() || text.starts_with('/') {
                text.clone()
            } else {
                format!("/{text}")
            };
            let mut router = ntex::router::Router::<()>::builder();
            router.resource(definition, ());
            let router = router.build();
            let parts: Vec<&str> = path.split('/').collect();
            let parameters = parts
                .iter()
                .enumerate()
                .filter(|(at, part)| {
                    part.contains('{') || (*at == parts.len() - 1 && part.ends_with('*'))
                })
                .count();
            probes(&path)
                .into_iter()
                .filter_map(|probe| {
                    let mut matched = ntex::router::Path::new(probe.as_str());
                    let taken = router.recognize(&mut matched).is_some();
                    let names: Vec<&str> = matched.iter().map(|(name, _)| name).collect();
                    if taken
                        && probe == path
                        && (names.len() != parameters || !underscores_apart(&names))
                    {
                        return Some(format!(
                            "{text:?} {probe:?}: {patterns:?} gives the parameters {names:?}"
                        ));
                    }
                    (taken != (probe == path))
                        .then(|| format!("{text:?} {probe:?}: {patterns:?} takes it: {taken}"))
                })
                .collect()
        })
        .collect()
}

/// Whether the names of `names` are pairwise different and each is made of
/// `_` alone.
fn underscores_apart(names: &[&str]) -> bool {
    distinct(names) && names.iter().all(|name| name.chars().all(|c| c == '_'))
}

lets_expect! {
    expect(misread_literals(texts)) as the_request_paths_that_the_pattern_of_a_literal_path_takes_other_than_that_path {
        let texts = literal_texts(Place::Alone);

        to are_none { equal(Vec::<String>::new()) }

        when the_character_is_in_a_segment_after_another {
            let texts = literal_texts(Place::AfterASegment);
            to are_none { equal(Vec::<String>::new()) }
        }
        when the_character_is_in_a_segment_before_another {
            let texts = literal_texts(Place::BeforeASegment);
            to are_none { equal(Vec::<String>::new()) }
        }
        when the_character_is_in_a_segment_before_a_trailing_slash {
            let texts = literal_texts(Place::BeforeATrailingSlash);
            to are_none { equal(Vec::<String>::new()) }
        }
        when the_path_does_not_begin_with_a_slash {
            let texts = literal_texts(Place::WithoutALeadingSlash);
            to are_none_for_the_path_after_a_slash { equal(Vec::<String>::new()) }
        }
        when the_path_has_other_forms {
            let texts = owned(&[
                "", "/", "//", "/a//b", "/a//", "/{", "/}", "/{}", "/{a}", "/{a}*", "/{a:.*}",
                "/*", "/a*", "/a.c*", "/{{", "/x{y}z*",
                "/a{/a{/a{/a{/a{/a{/a{/a{/a{/a{/a{/a{/a{/a{/a{/a{/a{", "/a{/b*", "/x{/y{/z*",
            ]);
            to are_none { equal(Vec::<String>::new()) }
        }
    }
}

/// Each text of at most `length` characters of `alphabet`.
fn texts_over(alphabet: &[char], length: usize) -> Vec<String> {
    let mut texts = vec![String::new()];
    let mut last = vec![String::new()];
    for _ in 0..length {
        last = last
            .iter()
            .flat_map(|text| alphabet.iter().map(move |c| format!("{text}{c}")))
            .collect();
        texts.extend(last.iter().cloned());
    }
    texts
}

/// Each text of `texts` for which [`compared`] gives a text other than
/// `unquote` of the `Url` of ntex-router, with both. A text for which
/// `compared` gives `None` is left out: `unquote` reads it with `%XX` left in
/// it, which [`NtexPattern::resource_misreads`] answers for.
fn readings_unlike_those_of_ntex_router(texts: Vec<String>) -> Vec<String> {
    texts
        .into_iter()
        .filter_map(|text| {
            let ours = compared(&text)?;
            let theirs = <ntex::url::Url as ntex::router::ResourcePath>::unquote(&text);
            (ours != theirs).then(|| format!("{text:?}: {ours:?}, ntex-router: {theirs:?}"))
        })
        .collect()
}

lets_expect! {
    expect(readings_unlike_those_of_ntex_router(texts_over(&['%', '4', '1', 'C', '3', 'A', '9', 'z'], 6))) as the_texts_of_up_to_six_characters_of_hex_digits_and_percent_signs_read_unlike_ntex_router {
        to are_none { equal(Vec::<String>::new()) }
    }

    expect(compared(part)) as the_text_with_which_ntex_router_compares_a_segment {
        let part = "a%20b";

        to has_the_byte_of_each_triple { equal(Some("a b".to_owned())) }

        when two_triples_write_a_character_beyond_ascii {
            let part = "caf%C3%A9";
            to has_that_character { equal(Some("café".to_owned())) }
        }
        when a_triple_writes_a_slash_with_lowercase_hex_digits {
            let part = "a%2fb";
            to has_the_slash { equal(Some("a/b".to_owned())) }
        }
        when a_triple_writes_a_percent_sign {
            let part = "a%2541";
            to has_the_percent_sign_before_the_rest { equal(Some("a%41".to_owned())) }
        }
        when a_percent_sign_stands_before_a_triple {
            let part = "%%41";
            to keeps_that_percent_sign_before_the_byte_of_the_triple { equal(Some("%A".to_owned())) }
        }
        when two_bytes_after_a_percent_sign_are_not_hex_digits {
            let part = "a%zz";
            to keeps_them { equal(Some("a%zz".to_owned())) }
        }
        when a_percent_sign_has_fewer_than_two_bytes_after_it {
            let part = "a%4";
            to keeps_them { equal(Some("a%4".to_owned())) }
        }
        when a_triple_writes_a_byte_that_begins_no_character {
            let part = "n%FF";
            to is_none { equal(None) }
        }
        when the_triples_write_a_part_of_a_character {
            let part = "n%C3";
            to is_none { equal(None) }
        }
    }
}

/// A text of [`misread_encoded_literals`], with the request paths that the
/// patterns of [`NtexPattern::literal`] of it take, and those that they do
/// not take.
#[derive(Clone, Debug)]
struct Encoded {
    text: String,
    taken: Vec<String>,
    refused: Vec<String>,
}

/// The [`Encoded`] of `text`, `taken` and `refused`.
fn encoded(text: &str, taken: &[&str], refused: &[&str]) -> Encoded {
    Encoded {
        text: text.to_owned(),
        taken: owned(taken),
        refused: owned(refused),
    }
}

/// The octets of the table of [`octet_texts`].
#[derive(Clone, Copy, Debug)]
enum Octets {
    /// `0x00` to `0x7F`, each of which ntex-router reads as a character.
    Ascii,
    /// `0x80` to `0xFF`, none of which begins or ends a character alone.
    BeyondAscii,
}

/// For each octet of `octets`, written as `%XX` with uppercase hex digits
/// and, when they differ, with lowercase ones, at each position
/// ([`Position`]) among letters, the path of `place` of that text.
///
/// An octet of [`Octets::Ascii`] is taken at its own path, and at that path
/// with the octet in place of its `%XX` when a request path can hold it and
/// it is neither `/` nor `%`, and not at the [`probes`] around its own path,
/// at that path with `%25` in place of its `%`, or with `/` in place of the
/// `%XX` of `/`.
/// A path of an octet of [`Octets::BeyondAscii`] takes no probe around that
/// path with `%25` in place of its `%`.
fn octet_texts(place: Place, octets: Octets) -> Vec<Encoded> {
    let octets = match octets {
        Octets::Ascii => 0x00..=0x7F,
        Octets::BeyondAscii => 0x80..=0xFF,
    };
    octets
        .flat_map(|octet: u8| {
            let mut triples = vec![format!("%{octet:02X}")];
            if format!("{octet:02x}") != format!("{octet:02X}") {
                triples.push(format!("%{octet:02x}"));
            }
            triples.into_iter().flat_map(move |triple| {
                Position::ALL.map(|at| {
                    let text = match at {
                        Position::First => format!("{triple}a"),
                        Position::Middle => format!("a{triple}b"),
                        Position::Last => format!("a{triple}"),
                    };
                    (octet, triple.clone(), placed(place, text))
                })
            })
        })
        .map(|(octet, triple, text)| {
            let path = if text.starts_with('/') {
                text.clone()
            } else {
                format!("/{text}")
            };
            let doubled = path.replace('%', "%25");
            if !octet.is_ascii() {
                return Encoded {
                    text,
                    taken: Vec::new(),
                    refused: probes(&doubled),
                };
            }
            let mut taken = vec![path.clone()];
            let raw = path.replace(&triple, &char::from(octet).to_string());
            if octet != b'/'
                && octet != b'%'
                && ntex::url::Url::parse_target(ntex::util::ByteString::from(raw.as_str()))
                    .is_ok_and(|uri| uri.path().as_str() == raw)
            {
                taken.push(raw);
            }
            let mut refused: Vec<String> = probes(&path)
                .into_iter()
                .filter(|probe| !taken.contains(probe))
                .collect();
            refused.push(doubled);
            if octet == b'/' {
                refused.push(path.replace(&triple, "/"));
            }
            Encoded {
                text,
                taken,
                refused,
            }
        })
        .collect()
}

/// For each case of `cases`, the panic of `ResourceDef::new` of ntex-router
/// on the patterns of [`NtexPattern::literal`] of its text, or each request
/// path of the case at which a router of those patterns alone, reading the
/// path as the `Url` of a request, with the guard of
/// [`NtexPattern::resource_misreads`], disagrees with the case, takes it
/// with two parameters of the same name or a parameter whose name holds a
/// character other than `_`, or that `Url` does not parse.
fn misread_encoded_literals(cases: Vec<Encoded>) -> Vec<String> {
    cases
        .into_iter()
        .flat_map(|case| {
            let Encoded {
                text,
                taken,
                refused,
            } = case;
            let pattern = NtexPattern::literal(&text);
            let patterns = pattern.patterns();
            let read = crate::tests::support::panics::quiet(|| {
                std::panic::catch_unwind(|| ntex::router::ResourceDef::new(patterns.clone()))
            });
            let Ok(definition) = read else {
                return vec![format!("{text:?}: ResourceDef::new panics on {patterns:?}")];
            };
            let mut router = ntex::router::Router::<()>::builder();
            router.resource(definition, ());
            let router = router.build();
            let expected = taken
                .into_iter()
                .map(|probe| (probe, true))
                .chain(refused.into_iter().map(|probe| (probe, false)));
            expected
                .filter_map(|(probe, expected)| {
                    let Ok(uri) =
                        ntex::url::Url::parse_target(ntex::util::ByteString::from(probe.as_str()))
                    else {
                        return Some(format!("{text:?} {probe:?}: Url does not parse it"));
                    };
                    let misread = pattern.resource_misreads(uri.path().as_str());
                    let mut matched = ntex::router::Path::new(uri);
                    let taken = router.recognize(&mut matched).is_some() && !misread;
                    let names: Vec<&str> = matched.iter().map(|(name, _)| name).collect();
                    if taken && !underscores_apart(&names) {
                        return Some(format!(
                            "{text:?} {probe:?}: {patterns:?} gives the parameters {names:?}"
                        ));
                    }
                    (taken != expected)
                        .then(|| format!("{text:?} {probe:?}: {patterns:?} takes it: {taken}"))
                })
                .collect()
        })
        .collect()
}

lets_expect! {
    expect(misread_encoded_literals(octet_texts(place, octets))) as the_request_paths_that_the_pattern_of_a_literal_path_with_a_percent_encoded_octet_takes {
        let place = Place::Alone;
        let octets = Octets::Ascii;

        to are_its_own_and_its_spellings { equal(Vec::<String>::new()) }

        when the_triple_is_in_a_segment_after_another {
            let place = Place::AfterASegment;
            to are_its_own_and_its_spellings { equal(Vec::<String>::new()) }
        }
        when the_triple_is_in_a_segment_before_another {
            let place = Place::BeforeASegment;
            to are_its_own_and_its_spellings { equal(Vec::<String>::new()) }
        }
        when the_triple_is_in_a_segment_before_a_trailing_slash {
            let place = Place::BeforeATrailingSlash;
            to are_its_own_and_its_spellings { equal(Vec::<String>::new()) }
        }
        when the_path_does_not_begin_with_a_slash {
            let place = Place::WithoutALeadingSlash;
            to are_its_own_and_its_spellings_after_a_slash { equal(Vec::<String>::new()) }
        }

        when the_octet_is_beyond_ascii {
            let octets = Octets::BeyondAscii;

            to are_not_the_paths_around_its_spelling_with_an_encoded_percent_sign { equal(Vec::<String>::new()) }

            when the_triple_is_in_a_segment_after_another {
                let place = Place::AfterASegment;
                to are_not_the_paths_around_its_spelling_with_an_encoded_percent_sign { equal(Vec::<String>::new()) }
            }
            when the_triple_is_in_a_segment_before_another {
                let place = Place::BeforeASegment;
                to are_not_the_paths_around_its_spelling_with_an_encoded_percent_sign { equal(Vec::<String>::new()) }
            }
            when the_triple_is_in_a_segment_before_a_trailing_slash {
                let place = Place::BeforeATrailingSlash;
                to are_not_the_paths_around_its_spelling_with_an_encoded_percent_sign { equal(Vec::<String>::new()) }
            }
            when the_path_does_not_begin_with_a_slash {
                let place = Place::WithoutALeadingSlash;
                to are_not_the_paths_around_its_spelling_with_an_encoded_percent_sign { equal(Vec::<String>::new()) }
            }
        }
    }

    expect(misread_encoded_literals(cases)) as the_request_paths_that_the_pattern_of_a_literal_path_with_percent_signs_takes {
        let cases = vec![
            encoded("/a%2520b", &["/a%2520b"], &["/a%20b", "/a%252520b", "/a%2520bx", "/a%2520"]),
            encoded("/caf%C3%A9", &["/caf%C3%A9", "/caf%c3%a9"], &["/caf%25C3%25A9", "/cafe", "/caf%C3%A9x"]),
            encoded("/a%7Bb%0Ac", &["/a%7Bb%0Ac"], &["/a%257Bb%250Ac", "/a%7Bb", "/a%7Bb%0Acx", "/ax"]),
            encoded("/%2F%7B%2A", &["/%2F%7B%2A"], &["/%252F%257B%252A", "//%7B%2A", "/%2F%7B", "/%2F%7B%2Ax"]),
            encoded("/x%2A", &["/x%2A"], &["/x%252A", "/xy", "/x", "/x%2Ay"]),
            encoded("/x%2A/", &["/x%2A/"], &["/x%252A/", "/x%2A", "/xy/"]),
        ];

        to are_its_own_and_its_spellings { equal(Vec::<String>::new()) }

        when a_percent_sign_of_the_path_begins_no_triple {
            let cases = vec![
                encoded("/a%", &["/a%", "/a%25"], &["/a", "/a%x", "/a%/x"]),
                encoded("/a%4", &["/a%4", "/a%254"], &["/a%40", "/a%4x", "/a"]),
                encoded("/a%zz", &["/a%zz", "/a%25zz"], &["/a%z", "/a%zzx"]),
                encoded(
                    "/a%%41",
                    &["/a%%41", "/a%A", "/a%25A", "/a%25%41"],
                    &["/a%25%2541", "/a%%4", "/a%41"],
                ),
                encoded(
                    "/a%4%41",
                    &["/a%4%41", "/a%254A", "/a%254%41"],
                    &["/a%254%2541", "/a%4A", "/a%4%4"],
                ),
            ];
            to are_its_own_and_its_spellings { equal(Vec::<String>::new()) }
        }
        when an_encoded_percent_sign_of_the_path_comes_before_hex_digits {
            let cases = vec![
                encoded("/m%25FE", &["/m%25FE"], &["/m%FE", "/m%fe", "/m%25fe", "/m%25FEx"]),
                encoded("/m%25C3", &["/m%25C3"], &["/m%C3", "/m%C3%2541"]),
                encoded("/x%25C3%25A9", &["/x%25C3%25A9"], &["/x%C3%25A9", "/x%25C3%A9", "/x%C3%A9"]),
                encoded("/a/m%25FE/b", &["/a/m%25FE/b"], &["/a/m%FE/b"]),
            ];
            to are_its_own_and_its_spellings_and_not_raw_triples_that_are_not_utf8 { equal(Vec::<String>::new()) }
        }
        when the_triples_of_the_path_write_bytes_that_are_not_utf8 {
            let cases = vec![
                encoded("/n%FF", &[], &["/n%25FF", "/n%25ff", "/n", "/n%25FFx"]),
                encoded("/n%C3", &[], &["/n%25C3", "/n"]),
                encoded("/n%C3%28", &[], &["/n%25C3%2528", "/n(", "/n%2528"]),
            ];
            to are_none { equal(Vec::<String>::new()) }
        }
    }
}

/// The pieces of the texts and request paths of
/// [`takings_unlike_one_decoding`]: a `%` alone, triples that write `%`, a
/// byte that begins no character, the two bytes of `é`, and hex digits.
const PERCENT_PIECES: [&str; 9] = ["%", "%25", "%FE", "%C3", "%A9", "A", "9", "F", "E"];

/// Each text of at most `count` pieces of `pieces`, once each.
fn pieces_over(pieces: &[&str], count: usize) -> Vec<String> {
    let mut texts = BTreeSet::from([String::new()]);
    let mut last = vec![String::new()];
    for _ in 0..count {
        last = last
            .iter()
            .flat_map(|text| pieces.iter().map(move |piece| format!("{text}{piece}")))
            .collect();
        texts.extend(last.iter().cloned());
    }
    texts.into_iter().collect()
}

/// The segments of `path` percent-decoded once, or `None` when one of them
/// is not UTF-8 then.
fn decoded_once(path: &str) -> Option<Vec<String>> {
    path.split('/')
        .map(|segment| {
            percent_encoding::percent_decode_str(segment)
                .decode_utf8()
                .ok()
                .map(|decoded| decoded.into_owned())
        })
        .collect()
}

/// Each pair of a text of `texts` and a request path of `probes`, each
/// after `/x`, at which a router of the patterns of [`NtexPattern::literal`]
/// of the text alone, reading the request path as the `Url` of a request,
/// with the guard of [`NtexPattern::resource_misreads`], takes the request
/// path when the segments of the two do not decode once ([`decoded_once`])
/// to the same UTF-8, or does not take it when they do.
fn takings_unlike_one_decoding(texts: &[String], probes: &[String]) -> Vec<String> {
    let probes: Vec<(String, ntex::url::Url)> = probes
        .iter()
        .map(|probe| {
            let path = format!("/x{probe}");
            let uri = ntex::url::Url::parse_target(ntex::util::ByteString::from(path.as_str()))
                .expect("the request path parses");
            (path, uri)
        })
        .collect();
    let mut unlike = Vec::new();
    for text in texts {
        let text = format!("/x{text}");
        let pattern = NtexPattern::literal(&text);
        let mut router = ntex::router::Router::<()>::builder();
        router.resource(ntex::router::ResourceDef::new(pattern.patterns()), ());
        let router = router.build();
        let own = decoded_once(&text);
        for (path, uri) in &probes {
            let expected = own.is_some() && decoded_once(path) == own;
            let taken = router
                .recognize(&mut ntex::router::Path::new(uri.clone()))
                .is_some()
                && !pattern.resource_misreads(uri.path().as_str());
            if taken != expected {
                unlike.push(format!("{text:?} {path:?}: taken: {taken}"));
            }
        }
    }
    unlike
}

lets_expect! {
    expect(takings_unlike_one_decoding(&texts, &texts)) as the_request_paths_that_the_pattern_of_a_literal_path_of_up_to_three_pieces_of_percent_signs_and_hex_digits_takes {
        let texts = pieces_over(&PERCENT_PIECES, 3);

        to are_those_whose_segments_decode_once_to_the_same_utf8 { equal(Vec::<String>::new()) }
    }
}

/// The pieces of the static texts and of the request path segments of
/// [`placed_takings_unlike_one_decoding`]: a triple that writes `%`, a byte
/// that begins no character, the first byte of `é`, and two hex digits.
const PLACED_PIECES: [&str; 4] = ["%25", "%FE", "%C3", "FE"];

/// A route path of [`placed_takings_unlike_one_decoding`].
#[derive(Clone, Copy, Debug)]
enum Placement {
    /// `/<text>`.
    Text,
    /// `/<text>/:id`.
    TextBeforeAParameter,
    /// `/:id/<text>`.
    ParameterBeforeText,
    /// `/<text>/<text>`.
    TwoTexts,
    /// `/<text>/`.
    TextBeforeASlash,
    /// `/<text>/*rest`.
    TextBeforeAWildcard,
}

/// What stands at a segment of the route path of a [`Placement`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Slot {
    /// A static text.
    Text,
    /// A parameter.
    Param,
    /// The empty segment after a last `/`.
    Empty,
    /// A wildcard.
    Tail,
}

impl Placement {
    /// The slots of the route path, in order.
    fn slots(self) -> &'static [Slot] {
        match self {
            Self::Text => &[Slot::Text],
            Self::TextBeforeAParameter => &[Slot::Text, Slot::Param],
            Self::ParameterBeforeText => &[Slot::Param, Slot::Text],
            Self::TwoTexts => &[Slot::Text, Slot::Text],
            Self::TextBeforeASlash => &[Slot::Text, Slot::Empty],
            Self::TextBeforeAWildcard => &[Slot::Text, Slot::Tail],
        }
    }
}

/// Each choice of one value of `values` for each of `count` places.
fn product(values: &[String], count: usize) -> Vec<Vec<String>> {
    (0..count).fold(vec![Vec::new()], |chosen, _| {
        chosen
            .iter()
            .flat_map(|before| {
                values.iter().map(move |value| {
                    let mut next = before.clone();
                    next.push(value.clone());
                    next
                })
            })
            .collect()
    })
}

/// Whether the request path segments `segments`, decoded once, are taken by
/// the route path of `slots` whose static texts are `texts`: each segment in
/// the place of a static text is UTF-8 that is the text decoded once, a
/// segment in the place of a parameter is not empty, and the segment after a
/// last `/` is empty. Slots without a segment are not asked about.
fn one_decoding_takes(slots: &[Slot], texts: &[String], segments: &[String]) -> bool {
    let decoded = |text: &str| {
        percent_encoding::percent_decode_str(text)
            .decode_utf8()
            .ok()
            .map(|decoded| decoded.into_owned())
    };
    let mut texts = texts.iter();
    slots
        .iter()
        .zip(segments)
        .all(|(slot, segment)| match slot {
            Slot::Text => {
                let text = texts.next().expect("a text for each static slot");
                decoded(segment).is_some() && decoded(segment) == decoded(text)
            }
            Slot::Param => !segment.is_empty(),
            Slot::Empty => segment.is_empty(),
            Slot::Tail => true,
        })
}

/// For the route path of `placement`, with each text of the values of at
/// most two pieces of [`PLACED_PIECES`] that is UTF-8 once decoded in each
/// place of a static text, each request path of one such value or none
/// before a path of one value for each segment of the route path, at which
/// the decision differs from [`one_decoding_takes`] of the segments after
/// that first value. The decision is that a router of the patterns of
/// [`NtexPattern::from_segments`] takes the path after the first value, and
/// that [`NtexPattern::resource_misreads`] of the whole path does not hold.
/// For a route path that ends with a wildcard, whose patterns are also
/// asked about its alias, only a decision to take is compared.
fn placed_takings_unlike_one_decoding(placement: Placement) -> Vec<String> {
    let values = pieces_over(&PLACED_PIECES, 2);
    let texts: Vec<String> = values
        .iter()
        .filter(|text| !text.is_empty() && decoded_once(text).is_some())
        .cloned()
        .collect();
    let prefixes: Vec<String> = std::iter::once(String::new())
        .chain(
            values
                .iter()
                .filter(|value| !value.is_empty())
                .map(|value| format!("/{value}")),
        )
        .collect();
    let slots = placement.slots();
    let tail = slots.last() == Some(&Slot::Tail);
    let mut probes = product(&values, slots.len());
    if tail {
        probes.extend(product(&values, slots.len() - 1));
    }
    let probes: Vec<(Vec<String>, String, ntex::url::Url)> = probes
        .into_iter()
        .map(|segments| {
            let path = format!("/{}", segments.join("/"));
            let uri = ntex::url::Url::parse_target(ntex::util::ByteString::from(path.as_str()))
                .expect("the request path parses");
            (segments, path, uri)
        })
        .collect();
    let count = slots.iter().filter(|slot| **slot == Slot::Text).count();
    let mut unlike = Vec::new();
    for chosen in product(&texts, count) {
        let mut chosen_texts = chosen.iter();
        let segments: Vec<PathSegment> = slots
            .iter()
            .map(|slot| match slot {
                Slot::Text => PathSegment::Static(
                    chosen_texts
                        .next()
                        .expect("a text for each static slot")
                        .clone()
                        .into(),
                ),
                Slot::Param => PathSegment::Param("id".into()),
                Slot::Empty => PathSegment::Static("/".into()),
                Slot::Tail => PathSegment::Splat("rest".into()),
            })
            .collect();
        let Ok(pattern) = NtexPattern::from_segments(&segments) else {
            unlike.push(format!("{placement:?} {chosen:?}: no pattern"));
            continue;
        };
        let mut router = ntex::router::Router::<()>::builder();
        router.resource(ntex::router::ResourceDef::new(pattern.patterns()), ());
        let router = router.build();
        for (segments, path, uri) in &probes {
            let routed = router
                .recognize(&mut ntex::router::Path::new(uri.clone()))
                .is_some();
            let expected = one_decoding_takes(slots, &chosen, segments);
            for prefix in &prefixes {
                let whole = format!("{prefix}{path}");
                let taken = routed && !pattern.resource_misreads(&whole);
                if taken != expected && (taken || !tail) {
                    unlike.push(format!(
                        "{placement:?} {chosen:?} {whole:?}: taken: {taken}"
                    ));
                }
            }
        }
    }
    unlike
}

lets_expect! {
    expect(placed_takings_unlike_one_decoding(placement)) as the_request_paths_under_a_prefix_of_at_most_one_segment_that_the_patterns_of_a_route_with_texts_of_percent_signs_and_hex_digits_take {
        let placement = Placement::Text;

        to are_those_whose_segments_decode_once_to_the_route_path { equal(Vec::<String>::new()) }

        when a_parameter_comes_after_the_text {
            let placement = Placement::TextBeforeAParameter;
            to are_those_whose_segments_decode_once_to_the_route_path { equal(Vec::<String>::new()) }
        }
        when a_parameter_comes_before_the_text {
            let placement = Placement::ParameterBeforeText;
            to are_those_whose_segments_decode_once_to_the_route_path { equal(Vec::<String>::new()) }
        }
        when another_text_comes_after_the_text {
            let placement = Placement::TwoTexts;
            to are_those_whose_segments_decode_once_to_the_route_path { equal(Vec::<String>::new()) }
        }
        when a_slash_comes_after_the_text {
            let placement = Placement::TextBeforeASlash;
            to are_those_whose_segments_decode_once_to_the_route_path { equal(Vec::<String>::new()) }
        }
        when a_wildcard_comes_after_the_text {
            let placement = Placement::TextBeforeAWildcard;
            to are_among_those_whose_segments_before_the_wildcard_decode_once_to_the_route_path { equal(Vec::<String>::new()) }
        }
    }
}

/// The [`LiteralRoute`] of the pattern `pattern` at `path`, with `others`.
fn literal_route<'a>(pattern: &str, path: &'a str, others: &[&'a str]) -> LiteralRoute<'a> {
    LiteralRoute {
        pattern: NtexPattern::verbatim(pattern.to_owned()),
        path,
        others: others.to_vec(),
    }
}

/// Each pair of different texts of `texts`, as the paths `/api/<text>`, in
/// either order, for which [`NtexPattern::literals`] gives other than one
/// route at the path first in byte order, with the other path, when
/// [`NtexPattern::literal`] of the two paths are equal, and a route at each
/// path, in byte order, when they are not; with what it gives.
fn routes_unlike_their_patterns(texts: Vec<String>) -> Vec<String> {
    let paths: Vec<String> = texts.iter().map(|text| format!("/api/{text}")).collect();
    let mut unlike = Vec::new();
    for (at, one) in paths.iter().enumerate() {
        for other in &paths[at + 1..] {
            let (low, high) = if one < other {
                (one.as_str(), other.as_str())
            } else {
                (other.as_str(), one.as_str())
            };
            let expected = if NtexPattern::literal(low) == NtexPattern::literal(high) {
                vec![LiteralRoute {
                    pattern: NtexPattern::literal(low),
                    path: low,
                    others: vec![high],
                }]
            } else {
                [low, high]
                    .into_iter()
                    .map(|path| LiteralRoute {
                        pattern: NtexPattern::literal(path),
                        path,
                        others: Vec::new(),
                    })
                    .collect()
            };
            for pair in [
                [one.as_str(), other.as_str()],
                [other.as_str(), one.as_str()],
            ] {
                let routes = NtexPattern::literals(pair);
                if routes != expected {
                    unlike.push(format!("{pair:?}: {routes:?}"));
                }
            }
        }
    }
    unlike
}

lets_expect! {
    expect(NtexPattern::literals(paths.iter().copied())) as the_routes_of_the_paths_of_server_functions {
        let paths: Vec<&str> = vec!["/api/a%41", "/api/aA"];

        to are_one_route_at_the_path_first_in_byte_order {
            equal(vec![literal_route("/api/aA", "/api/a%41", &["/api/aA"])])
        }

        when the_path_first_in_byte_order_comes_last {
            let paths: Vec<&str> = vec!["/api/aA", "/api/a%41"];
            to are_one_route_at_the_path_first_in_byte_order {
                equal(vec![literal_route("/api/aA", "/api/a%41", &["/api/aA"])])
            }
        }
        when the_paths_are_not_utf8_after_percent_decoding {
            let paths: Vec<&str> = vec!["/api/n%FF", "/api/m%FE"];
            to are_one_route_at_the_path_first_in_byte_order {
                equal(vec![literal_route("/api/{_:$x}", "/api/m%FE", &["/api/n%FF"])])
            }
        }
        when a_path_has_two_parts_that_are_not_utf8_after_percent_decoding {
            let paths: Vec<&str> = vec!["/api/m%FE/n%FF"];
            to are_a_route_whose_parameters_have_different_names {
                equal(vec![literal_route("/api/{_:$x}/{__:$x}", "/api/m%FE/n%FF", &[])])
            }
        }
        when a_path_has_two_parts_that_hold_an_opening_brace {
            let paths: Vec<&str> = vec!["/api/two{a}/more{b}"];
            to are_a_route_whose_parameters_have_different_names {
                equal(vec![literal_route(
                    "/api/{_:two\\x7Ba\\x7D}/{__:more\\x7Bb\\x7D}",
                    "/api/two{a}/more{b}",
                    &[],
                )])
            }
        }
        when the_same_path_comes_twice {
            let paths: Vec<&str> = vec!["/api/a", "/api/a"];
            to are_one_route_without_other_paths {
                equal(vec![literal_route("/api/a", "/api/a", &[])])
            }
        }
        when the_paths_have_different_patterns {
            let paths: Vec<&str> = vec!["/api/b", "/api/a%20b"];
            to are_a_route_at_each_path_in_byte_order {
                equal(vec![
                    literal_route("/api/a b", "/api/a%20b", &[]),
                    literal_route("/api/b", "/api/b", &[]),
                ])
            }
        }
        when there_are_no_paths {
            let paths: Vec<&str> = Vec::new();
            to are_none { equal(Vec::<LiteralRoute<'_>>::new()) }
        }
    }

    expect(routes_unlike_their_patterns(texts_over(&['%', '4', '1', 'A'], 4))) as the_routes_of_each_pair_of_paths_of_up_to_four_characters_of_hex_digits_and_percent_signs {
        to are_one_for_each_pattern_at_the_path_first_in_byte_order { equal(Vec::<String>::new()) }
    }
}

/// The ASCII characters that the canonical spelling of a path writes as they
/// are: those from `!` to `~` other than `"`, `#`, `%`, `/`, `<`, `>`, `?`,
/// `\`, `` ` ``, `{` and `}`.
const AS_IT_IS: &str =
    "!$&'()*+,-.0123456789:;=@ABCDEFGHIJKLMNOPQRSTUVWXYZ[]^_abcdefghijklmnopqrstuvwxyz|~";

/// What the walk of the routes does with a route of one static segment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// It gives the route a listing, and a request at the text of the
    /// segment gets the page of the route.
    Served,
    /// It gives the route no listing.
    Unlisted,
}

/// A class of the texts of [`static_texts`].
#[derive(Clone, Copy, Debug)]
pub(crate) enum TextClass {
    /// Each ASCII character other than `/`, as it is.
    AsciiCharacter,
    /// Each ASCII octet as `%XX` with uppercase hex digits.
    UppercaseAsciiTriple,
    /// Each ASCII octet whose hex digits hold a letter, as `%xx` with
    /// lowercase hex digits.
    LowercaseAsciiTriple,
    /// Each octet beyond ASCII as `%XX`, with uppercase and with lowercase hex
    /// digits.
    OctetBeyondAscii,
    /// Each character of [`BEYOND_ASCII`] as it is.
    CharacterBeyondAscii,
    /// Each character of [`BEYOND_ASCII`] as the `%XX` of its UTF-8 bytes
    /// with uppercase hex digits.
    UppercaseTriplesOfACharacter,
    /// Each character of [`BEYOND_ASCII`] as the `%xx` of its UTF-8 bytes
    /// with lowercase hex digits.
    LowercaseTriplesOfACharacter,
    /// Each head of [`PERCENT_HEADS`], a `%` that two hex digits do not
    /// follow, before each tail of [`PERCENT_TAILS`].
    PercentWithoutTwoHexDigits,
}

/// Texts that begin with a `%` that two hex digits do not follow.
const PERCENT_HEADS: [&str; 7] = ["%", "%%", "%z", "%4", "%zz", "%z4", "%4z"];

/// Texts after a head of [`PERCENT_HEADS`].
const PERCENT_TAILS: [&str; 8] = ["", "41", "FF", "C3%A9", "%41", "%FF", "%C3%A9", "%25"];

/// The texts of `class`, each at each position among letters, with what the
/// walk does with the route of a static segment of that text: it serves
/// the texts in the canonical spelling of a path whose percent-decoded bytes
/// are UTF-8, and lists no other.
pub(crate) fn static_texts(class: TextClass) -> Vec<(String, Outcome)> {
    let outcome = |served: bool| {
        if served {
            Outcome::Served
        } else {
            Outcome::Unlisted
        }
    };
    let units: Vec<(String, Outcome)> = match class {
        TextClass::AsciiCharacter => characters()
            .into_iter()
            .filter(|c| c.is_ascii() && *c != '/')
            .map(|c| (c.to_string(), outcome(AS_IT_IS.contains(c))))
            .collect(),
        TextClass::UppercaseAsciiTriple => (0u8..=0x7F)
            .map(|octet| {
                let served = !AS_IT_IS.contains(char::from(octet));
                (format!("%{octet:02X}"), outcome(served))
            })
            .collect(),
        TextClass::LowercaseAsciiTriple => (0u8..=0x7F)
            .filter(|octet| format!("{octet:02x}") != format!("{octet:02X}"))
            .map(|octet| (format!("%{octet:02x}"), Outcome::Unlisted))
            .collect(),
        TextClass::OctetBeyondAscii => (0x80u8..=0xFF)
            .flat_map(|octet| {
                let uppercase = format!("%{octet:02X}");
                let lowercase = format!("%{octet:02x}");
                let differs = lowercase != uppercase;
                std::iter::once(uppercase).chain(differs.then_some(lowercase))
            })
            .map(|triple| (triple, Outcome::Unlisted))
            .collect(),
        TextClass::CharacterBeyondAscii => BEYOND_ASCII
            .into_iter()
            .map(|c| (c.to_string(), Outcome::Unlisted))
            .collect(),
        TextClass::UppercaseTriplesOfACharacter => BEYOND_ASCII
            .into_iter()
            .map(|c| (triples(c, true), Outcome::Served))
            .collect(),
        TextClass::LowercaseTriplesOfACharacter => BEYOND_ASCII
            .into_iter()
            .map(|c| (triples(c, false), Outcome::Unlisted))
            .collect(),
        TextClass::PercentWithoutTwoHexDigits => {
            return PERCENT_HEADS
                .into_iter()
                .flat_map(|head| PERCENT_TAILS.map(|tail| format!("{head}{tail}")))
                .flat_map(|unit| Position::ALL.map(|at| around(&unit, at)))
                .map(|text| {
                    let outcome = outcome(in_the_spelling(&text));
                    (text, outcome)
                })
                .collect();
        }
    };
    units
        .into_iter()
        .flat_map(|(unit, outcome)| Position::ALL.map(|at| (around(&unit, at), outcome)))
        .collect()
}

/// `unit` at `position` among other letters.
fn around(unit: &str, position: Position) -> String {
    match position {
        Position::First => format!("{unit}a"),
        Position::Middle => format!("a{unit}b"),
        Position::Last => format!("a{unit}"),
    }
}

/// `c` in the canonical spelling of a path: as it is when it is of
/// [`AS_IT_IS`], and as the `%XX` of its UTF-8 bytes otherwise.
fn spelling_of(c: char) -> String {
    if AS_IT_IS.contains(c) {
        c.to_string()
    } else {
        triples(c, true)
    }
}

/// Whether `text` is in the canonical spelling of a path and its
/// percent-decoded bytes are UTF-8: each character is of [`AS_IT_IS`] or
/// begins a `%XX` with uppercase hex digits of an octet that is not.
fn in_the_spelling(text: &str) -> bool {
    let mut decoded = Vec::new();
    let mut rest = text.as_bytes();
    while let Some((&first, tail)) = rest.split_first() {
        if AS_IT_IS.as_bytes().contains(&first) {
            decoded.push(first);
            rest = tail;
            continue;
        }
        let digit = |byte: u8| b"0123456789ABCDEF".iter().position(|d| *d == byte);
        let triple = match rest {
            [b'%', high, low, ..] => digit(*high).zip(digit(*low)),
            _ => None,
        };
        let Some((high, low)) = triple else {
            return false;
        };
        let octet = u8::try_from(high * 16 + low).expect("two hex digits write an octet");
        if AS_IT_IS.as_bytes().contains(&octet) {
            return false;
        }
        decoded.push(octet);
        rest = &rest[3..];
    }
    String::from_utf8(decoded).is_ok()
}

/// The `%XX` of each UTF-8 byte of `c`, with uppercase hex digits when
/// `uppercase` holds and lowercase ones otherwise.
fn triples(c: char, uppercase: bool) -> String {
    c.to_string()
        .bytes()
        .map(|byte| {
            if uppercase {
                format!("%{byte:02X}")
            } else {
                format!("%{byte:02x}")
            }
        })
        .collect()
}

/// Texts outside the tables of [`static_texts`], with what the walk does
/// with the route of a static segment of that text.
pub(crate) fn other_static_texts() -> Vec<(String, Outcome)> {
    [
        ("caf%C3%A9", Outcome::Served),
        ("%E2%82%AC", Outcome::Served),
        ("%F0%9F%98%80", Outcome::Served),
        ("a%25zzb", Outcome::Served),
        ("100%25", Outcome::Served),
        ("aAb", Outcome::Served),
        ("%25%C3%A9", Outcome::Served),
        ("%%FF", Outcome::Unlisted),
        ("%%C3%A9", Outcome::Unlisted),
        ("%25%FF", Outcome::Unlisted),
        ("caf%c3%a9", Outcome::Unlisted),
        ("caf%C3%a9", Outcome::Unlisted),
        ("café", Outcome::Unlisted),
        ("€", Outcome::Unlisted),
        ("a%41b", Outcome::Unlisted),
        ("t%2A", Outcome::Unlisted),
        ("a%26b", Outcome::Unlisted),
        ("n%FF", Outcome::Unlisted),
        ("n%C3", Outcome::Unlisted),
        ("a%zzb", Outcome::Unlisted),
        ("100%", Outcome::Unlisted),
        (".", Outcome::Unlisted),
        ("..", Outcome::Unlisted),
        ("%2E", Outcome::Unlisted),
        ("%2e%2E", Outcome::Unlisted),
    ]
    .map(|(text, outcome)| (text.to_owned(), outcome))
    .to_vec()
}

/// The bytes of `text` percent-decoded as the README gives: from the left,
/// a `%` that two hex digits of either case follow is the octet that they
/// write, and every other byte, also a `%` that two hex digits do not
/// follow, is itself.
fn percent_decoded(text: &str) -> Vec<u8> {
    let digit = |byte: u8| char::from(byte).to_digit(16);
    let mut decoded = Vec::new();
    let mut rest = text.as_bytes();
    while let Some((&first, tail)) = rest.split_first() {
        if let [b'%', high, low, after @ ..] = rest
            && let (Some(high), Some(low)) = (digit(*high), digit(*low))
        {
            decoded.push(u8::try_from(high * 16 + low).expect("two hex digits write an octet"));
            rest = after;
        } else {
            decoded.push(first);
            rest = tail;
        }
    }
    decoded
}

/// Each text of `cases` that [`listing_patterns`] of the route of a static
/// segment of that text does not treat as the case says, with what it
/// gives: patterns for [`Outcome::Served`], and for [`Outcome::Unlisted`] a
/// cause whose text names the text in backticks and that is the one for the
/// [`percent_decoded`] bytes of the text: that it decodes to `.` or `..`,
/// that it is not UTF-8, and otherwise a canonical spelling that is
/// [`in_the_spelling`], decodes to the same bytes and has patterns.
fn causes_unlike(cases: Vec<(String, Outcome)>) -> Vec<String> {
    cases
        .into_iter()
        .filter_map(|(text, outcome)| {
            let given = listing_patterns(&[vec![s(&text)]]);
            let agrees = match (&given, outcome) {
                (Ok(_), Outcome::Served) => true,
                (Err(cause), Outcome::Unlisted) => {
                    let bytes = percent_decoded(&text);
                    let dot = bytes == b"." || bytes == b"..";
                    let utf8 = std::str::from_utf8(&bytes).is_ok();
                    let proposed = match cause {
                        NoListing::Spelling {
                            canonical: Some(canonical),
                            ..
                        } => {
                            !dot && utf8
                                && in_the_spelling(canonical)
                                && percent_decoded(canonical) == bytes
                                && listing_patterns(&[vec![s(canonical)]]).is_ok()
                        }
                        NoListing::Spelling {
                            canonical: None, ..
                        } => dot,
                        NoListing::NotUtf8 { .. } => !utf8,
                        NoListing::AfterWildcard => false,
                    };
                    proposed && cause.to_string().contains(&format!("`{text}`"))
                }
                (Ok(_), Outcome::Unlisted) | (Err(_), Outcome::Served) => false,
            };
            (!agrees).then(|| format!("{text:?}: {given:?}"))
        })
        .collect()
}

lets_expect! {
    expect(causes_unlike(cases)) as the_routes_of_static_texts_that_have_no_patterns {
        let cases = static_texts(TextClass::AsciiCharacter);

        to have_a_cause_that_names_the_text_and_its_spelling { equal(Vec::<String>::new()) }

        when the_text_holds_an_ascii_octet_as_a_triple_with_uppercase_hex_digits {
            let cases = static_texts(TextClass::UppercaseAsciiTriple);
            to have_a_cause_that_names_the_text_and_its_spelling { equal(Vec::<String>::new()) }
        }
        when the_text_holds_an_ascii_octet_as_a_triple_with_lowercase_hex_digits {
            let cases = static_texts(TextClass::LowercaseAsciiTriple);
            to have_a_cause_that_names_the_text_and_its_spelling { equal(Vec::<String>::new()) }
        }
        when the_text_holds_an_octet_beyond_ascii_alone {
            let cases = static_texts(TextClass::OctetBeyondAscii);
            to have_a_cause_that_names_the_text { equal(Vec::<String>::new()) }
        }
        when the_text_holds_a_character_beyond_ascii_as_it_is {
            let cases = static_texts(TextClass::CharacterBeyondAscii);
            to have_a_cause_that_names_the_text_and_its_spelling { equal(Vec::<String>::new()) }
        }
        when the_text_holds_a_character_beyond_ascii_as_triples_with_uppercase_hex_digits {
            let cases = static_texts(TextClass::UppercaseTriplesOfACharacter);
            to are_none { equal(Vec::<String>::new()) }
        }
        when the_text_holds_a_character_beyond_ascii_as_triples_with_lowercase_hex_digits {
            let cases = static_texts(TextClass::LowercaseTriplesOfACharacter);
            to have_a_cause_that_names_the_text_and_its_spelling { equal(Vec::<String>::new()) }
        }
        when the_text_holds_a_percent_sign_that_two_hex_digits_do_not_follow {
            let cases = static_texts(TextClass::PercentWithoutTwoHexDigits);
            to have_a_cause_that_names_the_text_and_its_spelling { equal(Vec::<String>::new()) }
        }
        when the_text_has_other_forms {
            let cases = other_static_texts();
            to have_a_cause_that_names_the_text_and_its_spelling { equal(Vec::<String>::new()) }
        }
    }
}

/// The text of the cause of [`listing_patterns`] of the route whose path
/// is `segments`, or `None` when it has patterns.
fn cause_of(segments: Vec<PathSegment>) -> Option<String> {
    listing_patterns(&segments.expand_optionals())
        .err()
        .map(|cause| cause.to_string())
}

lets_expect! {
    expect(cause_of(segments)) as the_cause_of_a_route_without_patterns {
        let segments = vec![s("a%41b")];

        to names_the_text_and_its_canonical_spelling {
            equal(Some("the static text `a%41b` is not in the canonical spelling of a path, `aAb`, and no request reaches a page at it".to_owned()))
        }

        when the_text_holds_a_character_beyond_ascii_as_it_is {
            let segments = vec![s("café")];
            to names_the_text_and_its_canonical_spelling {
                equal(Some("the static text `café` is not in the canonical spelling of a path, `caf%C3%A9`, and no request reaches a page at it".to_owned()))
            }
        }
        when the_text_is_not_utf8_once_percent_decoded {
            let segments = vec![s("n%FF")];
            to names_the_text_and_says_so {
                equal(Some("the static text `n%FF` is not UTF-8 once percent-decoded, and no request reaches a page at it".to_owned()))
            }
            when its_hex_digits_are_lowercase {
                let segments = vec![s("n%ff")];
                to names_the_text_and_says_so {
                    equal(Some("the static text `n%ff` is not UTF-8 once percent-decoded, and no request reaches a page at it".to_owned()))
                }
            }
            when a_percent_sign_that_two_hex_digits_do_not_follow_comes_before_the_octet {
                let segments = vec![s("%%FF")];
                to names_the_text_and_says_so {
                    equal(Some("the static text `%%FF` is not UTF-8 once percent-decoded, and no request reaches a page at it".to_owned()))
                }
            }
        }
        when a_percent_sign_that_two_hex_digits_do_not_follow_comes_before_the_triples_of_a_character {
            let segments = vec![s("%%C3%A9")];
            to names_the_text_and_its_canonical_spelling {
                equal(Some("the static text `%%C3%A9` is not in the canonical spelling of a path, `%25%C3%A9`, and no request reaches a page at it".to_owned()))
            }
        }
        when the_text_decodes_to_a_dot_segment {
            let segments = vec![s("%2e%2E")];
            to names_the_text_and_says_so {
                equal(Some("the static text `%2e%2E` decodes to `.` or `..`, and no request reaches a page at it".to_owned()))
            }
        }
        when the_text_has_parts {
            let segments = vec![s("a/b%41/c%42")];
            to names_the_first_part_outside_the_spelling {
                equal(Some("the static text `b%41` is not in the canonical spelling of a path, `bA`, and no request reaches a page at it".to_owned()))
            }
        }
        when the_text_comes_before_a_wildcard {
            let segments = vec![s("a%41b"), splat("rest")];
            to names_the_text_and_its_canonical_spelling {
                equal(Some("the static text `a%41b` is not in the canonical spelling of a path, `aAb`, and no request reaches a page at it".to_owned()))
            }
        }
        when the_text_comes_before_an_optional_parameter {
            let segments = vec![s("a%41b"), PathSegment::OptionalParam("o".into())];
            to names_the_text_and_its_canonical_spelling {
                equal(Some("the static text `a%41b` is not in the canonical spelling of a path, `aAb`, and no request reaches a page at it".to_owned()))
            }
        }
        when a_static_segment_with_a_text_follows_a_wildcard {
            let segments = vec![s("files"), splat("rest"), s("edit")];
            to says_that_a_wildcard_ends_a_pattern {
                equal(Some("the path has a required parameter, or a static segment with a text, after a wildcard, and the adapter writes a wildcard as the end of a pattern".to_owned()))
            }
        }
        when the_text_is_in_the_canonical_spelling {
            let segments = vec![s("aAb")];
            to is_none { equal(None) }
        }
    }
}

/// The paths of routes that hold a static segment of `text` before, after or
/// between other segments.
fn forms_around(text: &str) -> Vec<Vec<PathSegment>> {
    let optional = |name: &str| PathSegment::OptionalParam(name.to_owned().into());
    vec![
        vec![s(text), optional("o")],
        vec![s(text), splat("w")],
        vec![s(text), splat("w"), optional("o")],
        vec![s(text), splat("w"), param("p")],
        vec![s(text), splat("w"), s("edit")],
        vec![optional("o"), s(text), splat("w"), optional("o2")],
        vec![s("p"), s(text)],
    ]
}

/// Each route of [`forms_around`] a text of `cases` without patterns whose
/// cause ([`cause_of`]) is not the cause of the route of that text alone,
/// with both causes.
fn causes_unlike_that_of_the_text(cases: Vec<(String, Outcome)>) -> Vec<String> {
    cases
        .into_iter()
        .filter(|(_, outcome)| *outcome == Outcome::Unlisted)
        .flat_map(|(text, _)| {
            let alone = cause_of(vec![s(&text)]);
            forms_around(&text)
                .into_iter()
                .filter_map(move |segments| {
                    let given = cause_of(segments.clone());
                    (given != alone).then(|| format!("{segments:?}: {given:?}, not {alone:?}"))
                })
                .collect::<Vec<_>>()
        })
        .collect()
}

lets_expect! {
    expect(causes_unlike_that_of_the_text(cases)) as the_routes_around_a_static_text_that_has_no_patterns {
        let cases = static_texts(TextClass::AsciiCharacter);

        to have_the_cause_of_the_text_alone { equal(Vec::<String>::new()) }

        when the_text_holds_an_ascii_octet_as_a_triple_with_uppercase_hex_digits {
            let cases = static_texts(TextClass::UppercaseAsciiTriple);
            to have_the_cause_of_the_text_alone { equal(Vec::<String>::new()) }
        }
        when the_text_holds_an_ascii_octet_as_a_triple_with_lowercase_hex_digits {
            let cases = static_texts(TextClass::LowercaseAsciiTriple);
            to have_the_cause_of_the_text_alone { equal(Vec::<String>::new()) }
        }
        when the_text_holds_an_octet_beyond_ascii_alone {
            let cases = static_texts(TextClass::OctetBeyondAscii);
            to have_the_cause_of_the_text_alone { equal(Vec::<String>::new()) }
        }
        when the_text_holds_a_character_beyond_ascii_as_it_is {
            let cases = static_texts(TextClass::CharacterBeyondAscii);
            to have_the_cause_of_the_text_alone { equal(Vec::<String>::new()) }
        }
        when the_text_holds_a_character_beyond_ascii_as_triples_with_lowercase_hex_digits {
            let cases = static_texts(TextClass::LowercaseTriplesOfACharacter);
            to have_the_cause_of_the_text_alone { equal(Vec::<String>::new()) }
        }
        when the_text_holds_a_percent_sign_that_two_hex_digits_do_not_follow {
            let cases = static_texts(TextClass::PercentWithoutTwoHexDigits);
            to have_the_cause_of_the_text_alone { equal(Vec::<String>::new()) }
        }
        when the_text_has_other_forms {
            let cases = other_static_texts();
            to have_the_cause_of_the_text_alone { equal(Vec::<String>::new()) }
        }
    }
}
