//! The request paths that the route of a server function and the scope of
//! `site_pkg_dir_service` take when the path of the function or the
//! directory of the scope holds characters of the grammar of the patterns of
//! ntex-router.
//!
//! The server functions of this target are its own: the registry of server
//! functions is shared by the whole process, and `LeptosRoutes` registers a
//! route for each function of it.

mod support;

use leptos_ntex_unofficial as adapter;

use futures::FutureExt;
use leptos::config::LeptosOptions;
use leptos::prelude::*;
use leptos_ntex_unofficial::{LeptosRoutes, register_explicit, site_pkg_dir_service};
use lets_expect::*;
use ntex::http::{Method, header};
use ntex::web::{App, HttpResponse, test};
use std::future::Future;
use std::panic::AssertUnwindSafe;
use support::characters::{Position, characters, spelled};

/// What the default service of each application of this target answers.
const DEFAULT: &str = "DEFAULT-SERVICE";

/// What answered a request.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Answer {
    /// The route of a server function, with the body of its answer.
    Function(String),
    /// The package scope.
    PackageScope,
    /// The default service of the application.
    DefaultService,
    /// Nothing: the registration of the routes panicked with this message.
    Unregistered(String),
}

/// The output of `scenario`, run on an ntex System on this thread, or the
/// message of the panic of the build of the application in it, which
/// `build` makes. No panic of this thread prints.
fn built<A, B, S, T>(build: B, scenario: impl FnOnce(A) -> S + 'static) -> Result<T, String>
where
    A: 'static,
    B: Future<Output = A> + 'static,
    S: Future<Output = T> + 'static,
    T: 'static,
{
    support::panics::quiet(|| {
        support::runtime::system(
            "literal-paths",
            ntex::rt::Builder::testing,
            adapter::RequestRuntime::new(ntex::rt::DefaultRuntime),
        )
        .block_on(async move {
            match AssertUnwindSafe(build).catch_unwind().await {
                Ok(app) => Ok(scenario(app).await),
                Err(payload) => Err(payload
                    .downcast_ref::<&str>()
                    .map(|message| (*message).to_owned())
                    .or_else(|| payload.downcast_ref::<String>().cloned())
                    .unwrap_or_default()),
            }
        })
    })
}

/// That `answers` are `expected`, each.
fn each_answered_by(expected: Answer) -> impl Fn(&Vec<(String, Answer)>) -> AssertionResult {
    move |answers| {
        let other = answers
            .iter()
            .filter(|(_, answer)| *answer != expected)
            .map(|(path, answer)| format!("{path}: {answer:?}"))
            .collect::<Vec<_>>();
        if other.is_empty() {
            Ok(())
        } else {
            Err(AssertionError::new(other))
        }
    }
}

/// `path` with each byte other than an ASCII letter, an ASCII digit and `/`
/// percent-encoded.
fn percent_encoded(path: &str) -> String {
    path.bytes()
        .map(|byte| {
            if byte.is_ascii_alphanumeric() || byte == b'/' {
                char::from(byte).to_string()
            } else {
                format!("%{byte:02X}")
            }
        })
        .collect()
}

/// The values of `site_pkg_dir` of [`package_answers`].
#[derive(Clone, Copy, Debug)]
enum Directories {
    /// Each character of `characters` at each position (`spelled`).
    OfEachCharacter,
    /// Names that the grammar of ntex-router reads as a parameter, a tail
    /// match or a regex, and a plain name.
    InTheGrammarOfPatterns,
}

/// A request path of [`package_answers`] for the path `/<directory>`, the
/// directory without a `/` at either end.
#[derive(Clone, Copy, Debug)]
enum Probe {
    /// `/<directory>/app.js`.
    AFile,
    /// `/<directory>`.
    TheDirectory,
    /// `/<directory>x/app.js`.
    ALongerName,
    /// `/<directory>/app.js` with another last character of the directory,
    /// `x`, or `y` for a directory whose last character is `x`.
    AnotherLastCharacter,
    /// `/<directory>/app.js` without the last character of the directory.
    AShorterName,
}

/// The answers of an application with the package scope of each directory
/// of `directories` under a site root without files, and a default service,
/// to a `GET` of the path of `probe`, with that path percent-encoded
/// ([`percent_encoded`]), each after the directory and the path.
fn package_answers(directories: Directories, probe: Probe) -> Vec<(String, Answer)> {
    let directories = match directories {
        Directories::OfEachCharacter => characters()
            .into_iter()
            .flat_map(|c| Position::ALL.map(|at| spelled(c, at)))
            .collect::<Vec<_>>(),
        Directories::InTheGrammarOfPatterns => ["{x}", "a.c*", "{x}*", "a*", "a{b", "pkg"]
            .map(str::to_owned)
            .to_vec(),
    };
    directories
        .into_iter()
        .map(|directory| {
            let path = format!("/{}", directory.trim_matches('/'));
            let (last, last_character) = path.char_indices().last().expect("a path has a `/`");
            let other = if last_character == 'x' { 'y' } else { 'x' };
            let path = match probe {
                Probe::AFile => format!("{path}/app.js"),
                Probe::TheDirectory => path,
                Probe::ALongerName => format!("{path}x/app.js"),
                Probe::AnotherLastCharacter => format!("{}{other}/app.js", &path[..last]),
                Probe::AShorterName => format!("{}/app.js", &path[..last]),
            };
            let options = LeptosOptions::builder()
                .output_name("literal_paths")
                .site_root("/nonexistent-site-root-of-literal-paths")
                .site_pkg_dir(directory.as_str())
                .build();
            let uri = percent_encoded(&path);
            let answer = built(
                async move {
                    test::init_service(
                        App::new()
                            .service(site_pkg_dir_service(&options))
                            .default_service(ntex::web::to(|| async {
                                HttpResponse::Ok().body(DEFAULT)
                            })),
                    )
                    .await
                },
                move |app| async move {
                    let request = test::TestRequest::with_uri(&uri).to_request();
                    let response = test::call_service(&app, request).await;
                    if test::read_body(response).await == DEFAULT.as_bytes() {
                        Answer::DefaultService
                    } else {
                        Answer::PackageScope
                    }
                },
            );
            (
                format!("{directory:?} {path}"),
                answer.unwrap_or_else(Answer::Unregistered),
            )
        })
        .collect()
}

lets_expect! {
    expect(package_answers(directories, probe)) as the_answers_to_the_paths_around_the_package_directory {
        let directories = Directories::OfEachCharacter;
        let probe = Probe::AFile;

        to are_those_of_the_package_scope_for_a_file_below_it { each_answered_by(Answer::PackageScope) }

        when the_path_is_the_directory_itself {
            let probe = Probe::TheDirectory;
            to are_those_of_the_package_scope { each_answered_by(Answer::PackageScope) }
        }
        when the_path_names_a_directory_with_a_character_more {
            let probe = Probe::ALongerName;
            to are_those_of_the_default_service { each_answered_by(Answer::DefaultService) }
        }
        when the_path_names_a_directory_with_another_last_character {
            let probe = Probe::AnotherLastCharacter;
            to are_those_of_the_default_service { each_answered_by(Answer::DefaultService) }
        }
        when the_path_names_a_directory_without_its_last_character {
            let probe = Probe::AShorterName;
            to are_those_of_the_default_service { each_answered_by(Answer::DefaultService) }
        }

        when the_directory_is_written_in_the_grammar_of_patterns {
            let directories = Directories::InTheGrammarOfPatterns;

            to are_those_of_the_package_scope_for_a_file_below_it { each_answered_by(Answer::PackageScope) }

            when the_path_is_the_directory_itself {
                let probe = Probe::TheDirectory;
                to are_those_of_the_package_scope { each_answered_by(Answer::PackageScope) }
            }
            when the_path_names_a_directory_with_a_character_more {
                let probe = Probe::ALongerName;
                to are_those_of_the_default_service { each_answered_by(Answer::DefaultService) }
            }
            when the_path_names_a_directory_with_another_last_character {
                let probe = Probe::AnotherLastCharacter;
                to are_those_of_the_default_service { each_answered_by(Answer::DefaultService) }
            }
            when the_path_names_a_directory_without_its_last_character {
                let probe = Probe::AShorterName;
                to are_those_of_the_default_service { each_answered_by(Answer::DefaultService) }
            }
        }
    }
}

/// The status and the body of the answer of the package scope of the
/// directory `directory`, which holds the file `app.js`, to a `GET` of that
/// file, or the message of the panic of its registration.
fn served_file(directory: &'static str) -> Result<(u16, String), String> {
    let root = support::root::TempRoot::new("literal_paths");
    std::fs::create_dir(root.join(directory)).expect("the directory is created");
    std::fs::write(root.join(directory).join("app.js"), "served();").expect("the file is written");
    let options = LeptosOptions::builder()
        .output_name("literal_paths")
        .site_root(root.to_str().expect("the root is UTF-8"))
        .site_pkg_dir(directory)
        .build();
    built(
        async move { test::init_service(App::new().service(site_pkg_dir_service(&options))).await },
        move |app| async move {
            let uri = percent_encoded(&format!("/{directory}/app.js"));
            let response =
                test::call_service(&app, test::TestRequest::with_uri(&uri).to_request()).await;
            let status = response.status().as_u16();
            let body = test::read_body(response).await;
            (status, String::from_utf8_lossy(&body).into_owned())
        },
    )
}

lets_expect! {
    expect(served_file(directory)) as the_answer_for_a_file_of_a_package_directory_whose_name_holds_a_brace {
        let directory = "a{b";
        to is_the_file { equal(Ok((200, "served();".to_owned()))) }
    }
}

#[server(name = TailStar, prefix = "/literal-paths", endpoint = "tail*", server = leptos_ntex_unofficial::NtexServerFnBackend)]
async fn tail_star() -> Result<String, ServerFnError> {
    Ok("tail*".to_owned())
}

#[server(name = DotStar, prefix = "/literal-paths", endpoint = "dot.s*", server = leptos_ntex_unofficial::NtexServerFnBackend)]
async fn dot_star() -> Result<String, ServerFnError> {
    Ok("dot.s*".to_owned())
}

#[server(name = BracedSegment, prefix = "/literal-paths", endpoint = "seg{x}", server = leptos_ntex_unofficial::NtexServerFnBackend)]
async fn braced_segment() -> Result<String, ServerFnError> {
    Ok("seg{x}".to_owned())
}

#[server(name = OpenBrace, prefix = "/literal-paths", endpoint = "open{", server = leptos_ntex_unofficial::NtexServerFnBackend)]
async fn open_brace() -> Result<String, ServerFnError> {
    Ok("open{".to_owned())
}

#[server(name = BracedTail, prefix = "/literal-paths", endpoint = "{rest}*", server = leptos_ntex_unofficial::NtexServerFnBackend)]
async fn braced_tail() -> Result<String, ServerFnError> {
    Ok("{rest}*".to_owned())
}

#[server(name = WithoutALeadingSlash, prefix = "literal-paths", endpoint = "bare", server = leptos_ntex_unofficial::NtexServerFnBackend)]
async fn without_a_leading_slash() -> Result<String, ServerFnError> {
    Ok("bare".to_owned())
}

/// The answers of an application with the routes of `leptos_routes` for the
/// server functions of this target, and a default service, to a `POST`
/// without arguments of each path of `paths`, spelled with `{` as `%7B` and
/// `}` as `%7D`.
fn function_answers(paths: &'static [&'static str]) -> Vec<(String, Answer)> {
    register_explicit::<TailStar>();
    register_explicit::<DotStar>();
    register_explicit::<BracedSegment>();
    register_explicit::<OpenBrace>();
    register_explicit::<BracedTail>();
    register_explicit::<WithoutALeadingSlash>();
    let answers = built(
        async {
            test::init_service(
                App::new()
                    .leptos_routes(Vec::new(), || ())
                    .default_service(ntex::web::to(|| async { HttpResponse::Ok().body(DEFAULT) })),
            )
            .await
        },
        move |app| async move {
            let mut answers = Vec::new();
            for path in paths {
                let uri = path.replace('{', "%7B").replace('}', "%7D");
                let request = test::TestRequest::with_uri(&uri)
                    .method(Method::POST)
                    .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .header(header::ACCEPT, "application/json")
                    .to_request();
                let response = test::call_service(&app, request).await;
                let body = String::from_utf8_lossy(&test::read_body(response).await).into_owned();
                answers.push(if body == DEFAULT {
                    Answer::DefaultService
                } else {
                    Answer::Function(body)
                });
            }
            answers
        },
    );
    match answers {
        Ok(answers) => paths
            .iter()
            .map(|path| (*path).to_owned())
            .zip(answers)
            .collect(),
        Err(message) => paths
            .iter()
            .map(|path| ((*path).to_owned(), Answer::Unregistered(message.clone())))
            .collect(),
    }
}

/// `answers` with each path and each body owned.
fn function_answered(answers: &[(&str, &str)]) -> Vec<(String, Answer)> {
    answers
        .iter()
        .map(|(path, body)| ((*path).to_owned(), Answer::Function((*body).to_owned())))
        .collect()
}

lets_expect! {
    expect(function_answers(paths)) as the_answers_to_the_paths_of_server_functions {
        let paths: &[&str] = &[
            "/literal-paths/tail*",
            "/literal-paths/dot.s*",
            "/literal-paths/seg{x}",
            "/literal-paths/open{",
            "/literal-paths/{rest}*",
            "/literal-paths/bare",
        ];

        to are_those_of_the_function_of_each_path {
            equal(function_answered(&[
                ("/literal-paths/tail*", "\"tail*\""),
                ("/literal-paths/dot.s*", "\"dot.s*\""),
                ("/literal-paths/seg{x}", "\"seg{x}\""),
                ("/literal-paths/open{", "\"open{\""),
                ("/literal-paths/{rest}*", "\"{rest}*\""),
                ("/literal-paths/bare", "\"bare\""),
            ]))
        }

        when the_paths_are_other_paths_that_the_grammar_of_patterns_would_take {
            let paths: &[&str] = &[
                "/literal-paths/tailX",
                "/literal-paths/tail/a/b",
                "/literal-paths/tail.json",
                "/literal-paths/tail",
                "/literal-paths/dotXsY",
                "/literal-paths/dot.sX",
                "/literal-paths/segANY",
                "/literal-paths/seg",
                "/literal-paths/openX",
                "/literal-paths/anything/deep",
                "/literal-paths/x",
            ];
            to are_those_of_the_default_service { each_answered_by(Answer::DefaultService) }
        }
    }
}
