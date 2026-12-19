//! What the routes of the adapter that read `LeptosOptions` from the
//! configuration of the application answer, with and without them.
//!
//! The report about missing options is made once per process, so each case
//! runs in a fresh child process: the parent re-executes this binary with the
//! role [`process_role`] and the name of the case, and the child mounts a
//! static page through `LeptosRoutes` on `App`, another through
//! `register_leptos_routes` in a second application, and the fallback of
//! `file_and_error_handler` in both, requests each of them twice with each
//! method of the case, and prints what each request was answered.

mod support;

use leptos_ntex_unofficial as adapter;

use adapter::LeptosRoutes as _;
use leptos::prelude::*;
use leptos_router::{Method, SsrMode, static_routes::StaticRoute};
use lets_expect::*;
use ntex::{
    http,
    web::{App, State, WebAppConfig, test},
};
use support::process;

/// The paths that the child requests, in order, and whether the application
/// of `register_leptos_routes` answers each.
const REQUESTS: [(&str, bool); 6] = [
    ("/on-the-app", false),
    ("/on-the-app", false),
    ("/in-a-configuration", true),
    ("/in-a-configuration", true),
    ("/missing.txt", false),
    ("/missing.txt", false),
];

/// The line that the child writes to stderr when the options are missing.
const MISSING_OPTIONS: &str = "error: leptos_ntex_unofficial: no `LeptosOptions` in the \
     application configuration, so the routes of this adapter that read them answer 500; \
     register them with `App::with_config(WebAppConfig::new().set_value(options))`";

/// The text of [`Page`].
const PAGE_TEXT: &str = "page";

/// The text of the shell of the fallback.
const SHELL_TEXT: &str = "shell";

/// What the body of an answer holds.
#[derive(Clone, Debug)]
enum Body {
    Empty,
    /// A body that holds [`PAGE_TEXT`].
    ThePage,
    /// A body that holds [`SHELL_TEXT`].
    TheShell,
    Other(#[allow(dead_code, reason = "read through the Debug that the child prints")] String),
}

impl Body {
    /// What the body `body` holds.
    fn of(body: &[u8]) -> Self {
        match String::from_utf8_lossy(body).into_owned() {
            text if text.is_empty() => Self::Empty,
            text if text.contains(PAGE_TEXT) => Self::ThePage,
            text if text.contains(SHELL_TEXT) => Self::TheShell,
            text => Self::Other(text),
        }
    }
}

/// An application state whose error domain is its own.
#[derive(Clone)]
struct Bare;

/// The error domain of [`Bare`].
#[derive(Debug)]
struct BareError;

impl State for Bare {
    type Error = BareError;
}

#[component]
fn Page() -> impl IntoView {
    view! { <p>{PAGE_TEXT}</p> }
}

/// The status and the body of each of [`REQUESTS`], sent with each of
/// `methods` in turn, to an application with the state `state`, with the
/// options in its configuration when `registered` holds.
fn answers<St: State + Clone + Send>(
    state: St,
    registered: bool,
    methods: Vec<http::Method>,
) -> Vec<(u16, Body)> {
    let root = support::root::TempRoot::new("leptos_options_state");
    let options = LeptosOptions::builder()
        .output_name("leptos_options_state")
        .site_root(root.path().to_string_lossy().into_owned())
        .build();
    support::runtime::run(move || async move {
        let static_page = |path: &str| {
            vec![adapter::NtexRouteListing::new(
                path.to_owned(),
                SsrMode::Static(StaticRoute::new()),
                [Method::Get, Method::Post],
                vec![],
            )]
        };
        let config = || {
            if registered {
                WebAppConfig::new().set_value(options.clone())
            } else {
                WebAppConfig::new()
            }
        };
        let fallback = || {
            adapter::file_and_error_handler::<_, St, _>(|_: LeptosOptions| {
                view! { <p>{SHELL_TEXT}</p> }
            })
        };
        let on_the_app = test::init_service_st(
            state.clone(),
            App::<St>::new()
                .with_config(config())
                .leptos_routes(static_page("/on-the-app"), Page)
                .route("/{tail}*", fallback()),
        )
        .await;
        let in_a_configuration = test::init_service_st(
            state,
            App::<St>::new()
                .with_config(config())
                .configure(|cfg| {
                    adapter::register_leptos_routes(cfg, static_page("/in-a-configuration"), Page)
                })
                .route("/{tail}*", fallback()),
        )
        .await;
        let mut answers = Vec::new();
        for method in methods {
            for (path, configured) in REQUESTS {
                let app = if configured {
                    &in_a_configuration
                } else {
                    &on_the_app
                };
                let request = test::TestRequest::with_uri(path)
                    .method(method.clone())
                    .to_request();
                let response = test::call_service(app, request).await;
                let status = response.status().as_u16();
                answers.push((status, Body::of(&test::read_body(response).await)));
            }
        }
        answers
    })
}

fn scenario(case: &str) {
    process::observed(match case {
        "registered" => answers((), true, vec![http::Method::GET]),
        "missing" => answers((), false, vec![http::Method::GET]),
        "missing with a state of its own" => answers(Bare, false, vec![http::Method::GET]),
        "missing, requested with other methods" => answers(
            (),
            false,
            vec![
                http::Method::POST,
                http::Method::PUT,
                http::Method::from_bytes(b"PURGE").expect("PURGE is a method token"),
            ],
        ),
        _ => panic!("this spec has no case named {case}"),
    });
}

/// The role of a child process.
#[test]
fn process_role() {
    process::play(scenario);
}

lets_expect! {
    expect(process::fresh("process_role", case)) as an_application_with_static_pages_and_the_file_fallback {
        let case = "registered";

        to answers_the_page_and_the_shell_of_the_fallback {
            have(observation) equal(format!("{:?}", [
                (200, Body::ThePage),
                (200, Body::ThePage),
                (200, Body::ThePage),
                (200, Body::ThePage),
                (404, Body::TheShell),
                (404, Body::TheShell),
            ]))
        }

        to reports_nothing {
            have(stderr_lines) equal(Vec::<String>::new())
        }

        when the_options_are_not_in_its_configuration {
            let case = "missing";

            to answers_each_request_with_an_empty_500 {
                have(observation) equal(format!("{:?}", vec![(500, Body::Empty); 6]))
            }

            to reports_the_missing_options_once {
                have(stderr_lines) equal(vec![MISSING_OPTIONS.to_owned()])
            }

            // The static pages are listed for GET and POST, so a POST is
            // answered by the static routes on their paths and by the
            // fallback on `/missing.txt`; no listing takes PUT or the
            // extension method PURGE, so the fallback answers them on each
            // path. The report is not checked again here: the read of the
            // options that writes it does not read the method.
            when the_requests_have_a_method_other_than_get_and_head {
                let case = "missing, requested with other methods";

                to answers_each_request_with_an_empty_500 {
                    have(observation) equal(format!("{:?}", vec![(500, Body::Empty); 18]))
                }
            }

            when its_state_has_an_error_domain_of_its_own {
                let case = "missing with a state of its own";

                to answers_each_request_with_an_empty_500 {
                    have(observation) equal(format!("{:?}", vec![(500, Body::Empty); 6]))
                }

                to reports_the_missing_options_once {
                    have(stderr_lines) equal(vec![MISSING_OPTIONS.to_owned()])
                }
            }
        }
    }
}
