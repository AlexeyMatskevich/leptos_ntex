use super::*;

/// Why no request of a static render was built.
#[derive(Debug, PartialEq, Eq)]
enum NotBuilt {
    /// [`static_render_request`] refused the route.
    Refused(InvalidTarget),
    /// Building the request panicked.
    Panicked,
}

/// The path and query of the request that a static render of `route`
/// observes, or why no request was built.
fn target_of(route: &str) -> Result<String, NotBuilt> {
    let route = RoutePath::canonical(route).expect("a route");
    crate::tests::support::panics::quiet(|| {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            static_render_request(&route)
        }))
    })
    .map_err(|_| NotBuilt::Panicked)?
    .map(|request| request.uri().path_and_query().as_str().to_owned())
    .map_err(NotBuilt::Refused)
}

// The bounds are those of `Url::parse_target` in urly 1.4.2: a target of at
// most 65535 bytes, and `/.` kept before a target that begins with `//`.
lets_expect::lets_expect! {
    expect(target_of(&route)) as the_static_render_request {
        let route = "/t/plain".to_owned();

        to targets_the_route {
            equal(Ok("/t/plain".to_owned()))
        }

        when the_route_is_the_root {
            let route = "/".to_owned();
            to targets_the_root {
                equal(Ok("/".to_owned()))
            }
        }

        when the_route_holds_percent_encoded_bytes {
            let route = "/t/a%20b%C3%A9".to_owned();
            to targets_the_route_as_it_is_spelled {
                equal(Ok("/t/a%20b%C3%A9".to_owned()))
            }
        }

        when the_route_has_65534_bytes {
            let route = format!("/{}", "x".repeat(65_533));
            to targets_the_route {
                equal(Ok(format!("/{}", "x".repeat(65_533))))
            }
        }

        when the_route_has_65535_bytes_the_most_that_the_target_parser_accepts {
            let route = format!("/{}", "x".repeat(65_534));
            to targets_the_route {
                equal(Ok(format!("/{}", "x".repeat(65_534))))
            }
        }

        when the_route_has_65536_bytes {
            let route = format!("/{}", "x".repeat(65_535));
            to is_refused_as_an_invalid_target {
                equal(Err(NotBuilt::Refused(InvalidTarget)))
            }
        }

        when the_route_begins_with_an_empty_segment {
            let route = "//t".to_owned();

            to targets_the_route_as_it_is_spelled {
                equal(Ok("//t".to_owned()))
            }

            when the_route_has_65533_bytes_the_most_that_the_target_parser_accepts_after_its_prefix {
                let route = format!("//{}", "x".repeat(65_531));
                to targets_the_route {
                    equal(Ok(format!("//{}", "x".repeat(65_531))))
                }
            }

            when the_route_has_65534_bytes {
                let route = format!("//{}", "x".repeat(65_532));
                to is_refused_as_an_invalid_target {
                    equal(Err(NotBuilt::Refused(InvalidTarget)))
                }
            }
        }
    }
}
