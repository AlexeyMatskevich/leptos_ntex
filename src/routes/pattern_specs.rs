//! The patterns of ntex-router that [`NtexPattern::from_segments`] writes
//! for the path of a Leptos route, and the names that `ResourceDef::new` of
//! ntex-router reads.

use super::{NtexPattern, PathSegment, listing_patterns};
use leptos_router::{
    MatchNestedRoutes, NestedRoute, OptionalParamSegment, ParamSegment, PossibleRouteMatch,
    RouteDefs, StaticSegment, WildcardSegment,
};
use lets_expect::lets_expect;
use std::collections::HashSet;
use std::sync::Arc;

/// Where a character stands in a name or a text of the tables.
#[derive(Clone, Copy, Debug)]
enum Position {
    First,
    Middle,
    Last,
}

/// `c` at `position` among other letters.
fn spelled(c: char, position: Position) -> String {
    match position {
        Position::First => format!("{c}a"),
        Position::Middle => format!("a{c}b"),
        Position::Last => format!("a{c}"),
    }
}

/// The characters outside ASCII of the tables: a letter, a superscript
/// digit, an Arabic-Indic digit, a combining accent and a currency sign.
const BEYOND_ASCII: [char; 5] = ['é', '²', '٣', '\u{301}', '€'];

/// Each character of ASCII and of [`BEYOND_ASCII`].
fn characters() -> Vec<char> {
    (0u8..=0x7F).map(char::from).chain(BEYOND_ASCII).collect()
}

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
/// position.
fn table(shape: Shape) -> Vec<Vec<PathSegment>> {
    characters()
        .into_iter()
        .flat_map(|c| [Position::First, Position::Middle, Position::Last].map(|at| spelled(c, at)))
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
                vec![s("a{b")],
                vec![s("a*")],
                vec![s("a(*")],
                vec![s("a*"), s("/")],
                vec![s("a*"), PathSegment::Unit],
                vec![s("a*"), s("")],
                vec![s("a(*"), splat("rest")],
                vec![s("a{"), splat("rest")],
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
    NtexPattern::from_segments(&segments).map_or_else(Vec::new, |pattern| pattern.patterns())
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
            to keep_both_slashes { equal(owned(&["/blog//post"])) }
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
            let segments = vec![s("a}b"), s("a:b"), s("a*b")];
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
            let segments = vec![s("é*")];
            to match_the_text_with_a_regex { equal(owned(&["/{_:é\\x2A}"])) }
            when an_empty_static_segment_follows {
                let segments = vec![s("é*"), s("")];
                to match_the_text_with_a_regex { equal(owned(&["/{_:é\\x2A}"])) }
            }
            when a_unit_segment_follows {
                let segments = vec![s("é*"), PathSegment::Unit];
                to match_the_text_with_a_regex { equal(owned(&["/{_:é\\x2A}"])) }
            }
        }
        when a_static_text_holds_an_opening_brace {
            let segments = vec![s("a{b"), s("c")];
            to match_the_text_with_a_regex { equal(owned(&["/{_:a\\x7Bb}/c"])) }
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

/// A segment of the route paths of [`disagreements`].
type Segment = Arc<dyn PossibleRouteMatch + Send + Sync>;

/// The segments before the wildcard of a route of [`disagreements`]: none,
/// a static segment, a parameter and an optional parameter.
fn prefixes() -> Vec<Segment> {
    vec![
        Arc::new(()),
        Arc::new(StaticSegment("a")),
        Arc::new(ParamSegment("x")),
        Arc::new(OptionalParamSegment("o")),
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
fn sequences() -> Vec<(Segment, Segment)> {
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
fn request_paths() -> Vec<String> {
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

/// Each path of `paths` at which the Leptos router matches `routes` and no
/// pattern of [`listing_patterns`] of the routes that `routes` generates
/// takes it in ntex-router, or such a pattern takes it and the Leptos router
/// does not match it.
fn disagreements_of<C: MatchNestedRoutes>(routes: RouteDefs<C>, paths: &[String]) -> Vec<String> {
    let (_, generated) = routes.generate_routes();
    let segments = generated
        .into_iter()
        .map(|route| route.segments)
        .collect::<Vec<_>>();
    let mut router = ntex::router::Router::<()>::builder();
    for pattern in segments
        .iter()
        .cloned()
        .flat_map(|segments| listing_patterns(segments).unwrap_or_default())
    {
        router.rdef(ntex::router::ResourceDef::new(pattern.patterns()), ());
    }
    let router = router.build();
    paths
        .iter()
        .filter_map(|path| {
            let matched = routes.match_route(path).is_some();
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
/// [`prefixes`], a wildcard and a sequence of [`sequences`], held as
/// `nesting` says.
///
/// A parent route with an optional segment is left out: the Leptos router
/// then matches its child again against the whole path, and the segments
/// that such a route generates are those of one route at which it matches
/// other paths.
fn disagreements(nesting: Nesting) -> Vec<String> {
    let paths = request_paths();
    let wildcard = || Arc::new(WildcardSegment("w")) as Segment;
    prefixes()
        .into_iter()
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
