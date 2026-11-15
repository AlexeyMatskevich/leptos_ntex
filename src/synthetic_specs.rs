use super::*;

/// The target of the request that a static render of `route` observes, the
/// text of its refusal, or `Err` naming a panic while it is built.
fn target_of(route: &str) -> Result<String, String> {
    let route = RoutePath::canonical(route).expect("a route");
    crate::tests::support::panics::quiet(|| {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            static_render_request(&route)
        }))
    })
    .map_err(|_| "the request panicked while it was built".to_owned())?
    .map(|request| request.uri().to_string())
    .map_err(|refusal| refusal.to_string())
}

// `http::Uri` accepts at most 65534 bytes.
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

        when the_route_is_as_long_as_a_uri_can_be {
            let route = format!("/{}", "x".repeat(65_533));
            to targets_the_route {
                equal(Ok(format!("/{}", "x".repeat(65_533))))
            }
        }

        when the_route_is_one_byte_longer_than_a_uri_can_be {
            let route = format!("/{}", "x".repeat(65_534));
            to is_refused_as_an_invalid_target {
                equal(Err("the route of a static page is not a URI: uri too long".to_owned()))
            }
        }

        // `Url::parse_target` accepts at most 65535 bytes.
        when the_route_is_longer_than_the_target_parser_of_ntex_accepts {
            let route = format!("/{}", "x".repeat(65_535));
            to is_refused_as_an_invalid_target {
                equal(Err("the route of a static page is not a URI: url is too long".to_owned()))
            }
        }
    }
}
