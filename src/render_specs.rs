//! The selection of a page by the header fields of its request, and the
//! `Vary` of the response of a page.

use super::*;
use crate::tests::support;
use lets_expect::lets_expect;
use ntex::http::StatusCode;
use ntex::web::{App, test};

/// What [`PageSelection::of`] gives for a request with an
/// `Islands-Router` field when `with_header`: its
/// [`islands_navigation`](PageSelection::islands_navigation) and its
/// [`selected_by`](PageSelection::selected_by).
fn selection(with_header: bool) -> (bool, &'static [Selector]) {
    let mut headers = ntex::http::HeaderMap::new();
    if with_header {
        headers.insert(
            ntex::http::header::HeaderName::from_static("islands-router"),
            ntex::http::header::HeaderValue::from_static("1"),
        );
    }
    let selection = PageSelection::of(&headers);
    (selection.islands_navigation(), selection.selected_by())
}

#[cfg(all(test, feature = "islands-router"))]
lets_expect! {
    expect(selection(with_header)) as the_selection_of_a_page_with_the_islands_router {
        let with_header = false;
        to is_no_navigation_selected_by_islands_router { equal((false, &[Selector::IslandsRouter][..])) }
        when the_islands_router_header_is_present {
            let with_header = true;
            to is_a_navigation_selected_by_islands_router { equal((true, &[Selector::IslandsRouter][..])) }
        }
    }
}

/// Each of `values` paired with the
/// [`islands_navigation`](PageSelection::islands_navigation) that
/// [`PageSelection::of`] gives for a request whose `Islands-Router` field
/// holds it.
#[cfg(all(test, feature = "islands-router"))]
fn navigation_by_value(values: &[&'static str]) -> Vec<(&'static str, bool)> {
    values
        .iter()
        .map(|&value| {
            let mut headers = ntex::http::HeaderMap::new();
            headers.insert(
                ntex::http::header::HeaderName::from_static("islands-router"),
                ntex::http::header::HeaderValue::from_static(value),
            );
            (value, PageSelection::of(&headers).islands_navigation())
        })
        .collect()
}

// The presence of the field names a navigation, as the client of the islands
// router sends it with the value "true"; the field is not read without the
// islands router.
#[cfg(all(test, feature = "islands-router"))]
lets_expect! {
    expect(navigation_by_value(&["true", "false", ""])) as the_selection_of_a_page_by_the_value_of_the_islands_router_field {
        to is_a_navigation_whatever_the_value { equal(vec![("true", true), ("false", true), ("", true)]) }
    }
}

#[cfg(all(test, not(feature = "islands-router")))]
lets_expect! {
    expect(selection(with_header)) as the_selection_of_a_page_without_the_islands_router {
        let with_header = false;
        to is_no_navigation_selected_by_no_field { equal((false, &[][..])) }
        when the_islands_router_header_is_present {
            let with_header = true;
            to is_no_navigation_selected_by_no_field { equal((false, &[][..])) }
        }
    }
}

/// The handler of the adapter that answers the request of a page.
#[derive(Clone, Copy, Debug)]
enum PageEntry {
    /// The route that `LeptosRoutes` registers for an out-of-order
    /// listing at `/page`, for a `GET` request to `/page`.
    ListedRoute,
    /// The shell of `file_and_error_handler` for a `GET` request to
    /// `/missing`, a path without a file under its site root.
    Shell,
}

/// The status and the members of the `Vary` of the response of `entry`
/// to a request with an `Islands-Router` field when `with_header`.
fn page_vary(entry: PageEntry, with_header: bool) -> (StatusCode, Vec<String>) {
    use crate::LeptosRoutes;
    use crate::tests::support::root::TempRoot;
    use leptos::prelude::*;
    support::runtime::run(move || async move {
        let page = || view! { <p>"page"</p> };
        let root = TempRoot::new("page_vary");
        let options = leptos::config::LeptosOptions::builder()
            .output_name("page_vary")
            .site_root(root.path().to_string_lossy().into_owned())
            .site_pkg_dir("pkg")
            .build();
        let (app, uri) = match entry {
            PageEntry::ListedRoute => (
                test::init_service(App::new().leptos_routes_with_context(
                    vec![crate::NtexRouteListing::new(
                        "/page".to_owned(),
                        SsrMode::OutOfOrder,
                        [Method::Get],
                        vec![],
                    )],
                    || (),
                    page,
                ))
                .await,
                "/page",
            ),
            PageEntry::Shell => (
                test::init_service(
                    App::new()
                        .with_config(ntex::web::WebAppConfig::new().set_value(options))
                        .route(
                            "/{tail}*",
                            crate::file_and_error_handler::<_, (), ()>(move |_| page()),
                        ),
                )
                .await,
                "/missing",
            ),
        };
        let mut request = test::TestRequest::get().uri(uri);
        if with_header {
            request = request.header("Islands-Router", "1");
        }
        let response = test::call_service(&app, request.to_request()).await;
        let status = response.status();
        let members = response
            .headers()
            .get_all(ntex::http::header::VARY)
            .filter_map(|value| value.to_str().ok())
            .flat_map(|value| value.split(','))
            .map(|member| member.trim().to_owned())
            .collect();
        let _ = test::read_body(response).await;
        (status, members)
    })
}

#[cfg(all(test, feature = "islands-router"))]
lets_expect! {
    expect(page_vary(entry, with_header)) as the_vary_of_a_page_with_the_islands_router {
        let entry = PageEntry::ListedRoute;
        let with_header = false;
        to names_islands_router { equal((StatusCode::OK, vec!["Islands-Router".to_owned()])) }
        when the_islands_router_header_is_present {
            let with_header = true;
            to names_islands_router { equal((StatusCode::OK, vec!["Islands-Router".to_owned()])) }
        }
        when it_is_the_shell_of_the_file_fallback {
            let entry = PageEntry::Shell;
            to names_islands_router { equal((StatusCode::NOT_FOUND, vec!["Islands-Router".to_owned()])) }
            when the_islands_router_header_is_present {
                let with_header = true;
                to names_islands_router { equal((StatusCode::NOT_FOUND, vec!["Islands-Router".to_owned()])) }
            }
        }
    }
}

#[cfg(all(test, not(feature = "islands-router")))]
lets_expect! {
    expect(page_vary(entry, with_header)) as the_vary_of_a_page_without_the_islands_router {
        let entry = PageEntry::ListedRoute;
        let with_header = true;
        to names_no_field { equal((StatusCode::OK, Vec::<String>::new())) }
        when it_is_the_shell_of_the_file_fallback {
            let entry = PageEntry::Shell;
            to names_no_field { equal((StatusCode::NOT_FOUND, Vec::<String>::new())) }
        }
    }
}
