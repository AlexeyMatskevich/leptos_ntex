//! The pages that [`ListedRoute::into_static_paths`] gives for the
//! expansions of the optional parameters of a route and the values of its
//! prerendered parameters, in the order in which it gives them.

use super::{ListedRoute, PathSegment, RouteListing, SsrMode};
use leptos_router::static_routes::{StaticParamsMap, StaticRoute};
use lets_expect::lets_expect;

/// The paths, as written, of the pages of the route at `segments` in `mode`,
/// or `None` when the route has no static pages.
fn written(segments: Vec<PathSegment>, mode: SsrMode) -> Option<Vec<String>> {
    let Ok(listed) = ListedRoute::of(RouteListing::new(segments, mode, [], [])) else {
        panic!("the route has no listing");
    };
    futures::executor::block_on(listed.into_static_paths())
        .map(|pages| pages.into_iter().map(|(path, _)| path).collect())
}

/// A static mode whose `prerender_params` give `params`.
fn prerendering(params: &[(&str, &[&str])]) -> SsrMode {
    let map: StaticParamsMap = params
        .iter()
        .map(|(name, values)| {
            let values = values.iter().map(|value| (*value).to_owned()).collect();
            ((*name).to_owned(), values)
        })
        .collect();
    SsrMode::Static(StaticRoute::new().prerender_params(move || std::future::ready(map.clone())))
}

/// `paths` as owned strings.
fn paths(paths: &[&str]) -> Option<Vec<String>> {
    Some(paths.iter().map(|path| (*path).to_owned()).collect())
}

/// A static segment.
fn fixed(text: &'static str) -> PathSegment {
    PathSegment::Static(text.into())
}

/// A required parameter.
fn param(name: &'static str) -> PathSegment {
    PathSegment::Param(name.into())
}

/// An optional parameter.
fn optional(name: &'static str) -> PathSegment {
    PathSegment::OptionalParam(name.into())
}

lets_expect! {
    expect(written(segments, mode)) as the_written_paths_of_the_pages_of_a_route {
        let segments = vec![fixed("blog"), optional("page")];
        let mode = SsrMode::Static(StaticRoute::new());

        when the_route_ends_with_an_optional_parameter {
            when it_has_no_prerendered_parameters {
                to are_the_path_without_the_parameter { equal(paths(&["/blog"])) }
            }

            when the_parameter_has_two_values {
                let mode = prerendering(&[("page", &["1", "2"])]);
                to are_each_value_then_the_path_without_the_parameter {
                    equal(paths(&["/blog/1", "/blog/2", "/blog"]))
                }
            }

            when the_parameter_repeats_a_value {
                let mode = prerendering(&[("page", &["1", "1"])]);
                to are_the_value_once_then_the_path_without_the_parameter {
                    equal(paths(&["/blog/1", "/blog"]))
                }
            }

            when the_map_has_no_value_for_the_parameter {
                let mode = prerendering(&[("other", &["1"])]);
                to are_the_path_without_the_parameter { equal(paths(&["/blog"])) }
            }
        }

        when the_route_begins_with_an_optional_parameter {
            let segments = vec![optional("lang"), fixed("about")];
            let mode = prerendering(&[("lang", &["en"])]);
            to are_the_value_then_the_path_without_the_parameter {
                equal(paths(&["/en/about", "/about"]))
            }
        }

        when two_optional_parameters_have_one_value {
            let segments = vec![fixed("a"), optional("b"), optional("c")];
            let mode = prerendering(&[("b", &["x"]), ("c", &["x"])]);
            to are_each_page_once_in_the_order_of_the_expansions {
                equal(paths(&["/a/x/x", "/a/x", "/a"]))
            }
        }

        when a_slash_segment_stands_before_a_static_segment {
            let segments = vec![fixed("blog"), fixed("/"), fixed("post")];
            to are_the_path_without_the_slash_segment { equal(paths(&["/blog/post"])) }
        }

        when a_slash_segment_stands_before_an_optional_parameter {
            let segments = vec![fixed("blog"), fixed("/"), optional("page")];
            let mode = prerendering(&[("page", &["1"])]);
            to are_the_value_without_the_slash_segment_then_the_path_with_a_trailing_slash {
                equal(paths(&["/blog/1", "/blog/"]))
            }
        }

        when the_route_has_a_required_parameter {
            let segments = vec![fixed("blog"), param("page")];

            when it_has_no_prerendered_parameters {
                to are_none_of_its_paths { equal(paths(&[])) }
            }

            when two_values_spell_one_page {
                let mode = prerendering(&[("page", &["k", "%6B"])]);
                to are_the_first_spelling { equal(paths(&["/blog/k"])) }
            }

            when values_give_paths_that_name_no_page {
                let mode = prerendering(&[("page", &["index", "index", "%69ndex"])]);
                to are_each_distinct_text_once { equal(paths(&["/blog/index", "/blog/%69ndex"])) }
            }
        }

        when the_route_is_not_static {
            let mode = SsrMode::Async;
            to are_none { equal(None) }
        }
    }
}
