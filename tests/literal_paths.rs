//! The request paths that the route of a server function and the scope of
//! `site_pkg_dir_service` take when the path of the function or the
//! directory of the scope holds characters of the grammar of the patterns of
//! ntex-router or percent-encoded octets, and which paths of server functions
//! a registration of `LeptosRoutes` leaves to the application.
//!
//! The server functions of this target are its own: the registry of server
//! functions is shared by the whole process, and `LeptosRoutes` registers a
//! route for each function of it.

mod support;

use leptos_ntex_unofficial as adapter;

use futures::FutureExt;
use leptos::config::LeptosOptions;
use leptos::prelude::*;
use leptos_ntex_unofficial::{LeptosRoutes, leptos_routes_service, site_pkg_dir_service};
use lets_expect::*;
use ntex::http::{Method, Request, Response, header};
use ntex::service::Pipeline;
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
/// `build` makes. No panic of this thread prints. The panic of the build
/// begins on the thread of the System and is caught in its future, which a
/// run of support::runtime would count. The scenario is a named step with
/// the step deadline.
fn built<A, B, S, T>(build: B, scenario: impl FnOnce(A) -> S + 'static) -> Result<T, String>
where
    A: 'static,
    B: Future<Output = A> + 'static,
    S: Future<Output = T> + 'static,
    T: 'static,
{
    support::panics::quiet(|| {
        support::runtime::block_on(
            support::runtime::system(
                "literal-paths",
                ntex::rt::Builder::testing,
                adapter::RequestRuntime::new(ntex::rt::DefaultRuntime),
            ),
            || async move {
                match AssertUnwindSafe(build).catch_unwind().await {
                    Ok(app) => Ok(support::runtime::within(
                        "the scenario of the built application",
                        scenario(app),
                    )
                    .await),
                    Err(payload) => Err(payload
                        .downcast_ref::<&str>()
                        .map(|message| (*message).to_owned())
                        .or_else(|| payload.downcast_ref::<String>().cloned())
                        .unwrap_or_default()),
                }
            },
        )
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
    /// Names with `%` and two hex digits, whose request paths are sent as
    /// they are written rather than percent-encoded.
    PercentEncoded,
    /// Names with `%25` before two hex digits that, with `%` in place of
    /// that `%25`, are not the name once percent-decoded; their request
    /// paths are sent as they are written.
    EncodedPercentSignBeforeHexDigits,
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
    /// `/<directory>/app.js` with `%25` in place of each `%`.
    AFileWithEachPercentSignEncoded,
    /// `/<directory>/app.js` with `%` in place of each `%25`.
    AFileWithEachEncodedPercentSignAsItIs,
    /// `/<directory>/<directory>`, the second with `%` in place of each
    /// `%25`.
    AFileNamedAsTheDirectoryWithEachEncodedPercentSignAsItIs,
}

/// The answers of an application with the package scope of each directory
/// of `directories` under a site root without files, and a default service,
/// to a `GET` of the path of `probe`, with that path percent-encoded
/// ([`percent_encoded`]) unless `table` is [`Directories::PercentEncoded`]
/// or [`Directories::EncodedPercentSignBeforeHexDigits`], each after the
/// directory and the path.
fn package_answers(table: Directories, probe: Probe) -> Vec<(String, Answer)> {
    let directories = match table {
        Directories::OfEachCharacter => characters()
            .into_iter()
            .flat_map(|c| Position::ALL.map(|at| spelled(c, at)))
            .collect::<Vec<_>>(),
        Directories::InTheGrammarOfPatterns => ["{x}", "a.c*", "{x}*", "a*", "a{b", "pkg"]
            .map(str::to_owned)
            .to_vec(),
        Directories::PercentEncoded => ["a%20b", "a%2Fb", "a%25b", "a%7Bb", "caf%C3%A9s"]
            .map(str::to_owned)
            .to_vec(),
        Directories::EncodedPercentSignBeforeHexDigits => {
            ["p%25FE", "p%25C3", "p%25ff", "p%25C3%25A9"]
                .map(str::to_owned)
                .to_vec()
        }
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
                Probe::AFileWithEachPercentSignEncoded => {
                    format!("{path}/app.js").replace('%', "%25")
                }
                Probe::AFileWithEachEncodedPercentSignAsItIs => {
                    format!("{path}/app.js").replace("%25", "%")
                }
                Probe::AFileNamedAsTheDirectoryWithEachEncodedPercentSignAsItIs => {
                    format!("{path}{}", path.replace("%25", "%"))
                }
            };
            let options = LeptosOptions::builder()
                .output_name("literal_paths")
                .site_root("/nonexistent-site-root-of-literal-paths")
                .site_pkg_dir(directory.as_str())
                .build();
            let uri = match table {
                Directories::PercentEncoded | Directories::EncodedPercentSignBeforeHexDigits => {
                    path.clone()
                }
                Directories::OfEachCharacter | Directories::InTheGrammarOfPatterns => {
                    percent_encoded(&path)
                }
            };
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

        when the_directory_holds_percent_encoded_octets {
            let directories = Directories::PercentEncoded;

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
            when the_path_writes_each_percent_sign_of_the_directory_as_percent_25 {
                let probe = Probe::AFileWithEachPercentSignEncoded;
                to are_those_of_the_default_service { each_answered_by(Answer::DefaultService) }
            }
        }

        when the_directory_holds_an_encoded_percent_sign_before_hex_digits {
            let directories = Directories::EncodedPercentSignBeforeHexDigits;

            to are_those_of_the_package_scope_for_a_file_below_it { each_answered_by(Answer::PackageScope) }

            when the_path_writes_each_encoded_percent_sign_of_the_directory_as_a_percent_sign {
                let probe = Probe::AFileWithEachEncodedPercentSignAsItIs;
                to are_those_of_the_default_service { each_answered_by(Answer::DefaultService) }
            }
            when the_path_names_a_file_below_it_that_writes_each_encoded_percent_sign_of_the_directory_as_a_percent_sign {
                let probe = Probe::AFileNamedAsTheDirectoryWithEachEncodedPercentSignAsItIs;
                to are_those_of_the_default_service_where_ntex_router_reads_that_file_as_the_directory {
                    equal(vec![
                        ("\"p%25FE\" /p%25FE/p%FE".to_owned(), Answer::DefaultService),
                        ("\"p%25C3\" /p%25C3/p%C3".to_owned(), Answer::DefaultService),
                        ("\"p%25ff\" /p%25ff/p%ff".to_owned(), Answer::PackageScope),
                        ("\"p%25C3%25A9\" /p%25C3%25A9/p%C3%A9".to_owned(), Answer::PackageScope),
                    ])
                }
            }
        }
    }
}

/// How [`served_file`] writes the path of its request.
#[derive(Clone, Copy, Debug)]
enum Spelling {
    /// Percent-encoded ([`percent_encoded`]).
    EachByteEncoded,
    /// As the path is written.
    AsWritten,
}

/// The status and the body of the answer of the package scope of the
/// directory `directory`, which holds the file `app.js`, to a `GET` of that
/// file spelled as `spelling` says, or the message of the panic of its
/// registration.
fn served_file(directory: &'static str, spelling: Spelling) -> Result<(u16, String), String> {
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
            let path = format!("/{directory}/app.js");
            let uri = match spelling {
                Spelling::EachByteEncoded => percent_encoded(&path),
                Spelling::AsWritten => path,
            };
            let response =
                test::call_service(&app, test::TestRequest::with_uri(&uri).to_request()).await;
            let status = response.status().as_u16();
            let body = test::read_body(response).await;
            (status, String::from_utf8_lossy(&body).into_owned())
        },
    )
}

lets_expect! {
    expect(served_file(directory, Spelling::EachByteEncoded)) as the_answer_for_a_file_of_a_package_directory_whose_name_holds_a_brace {
        let directory = "a{b";
        to is_the_file { equal(Ok((200, "served();".to_owned()))) }
    }

    expect(served_file(directory, Spelling::AsWritten)) as the_answer_for_a_file_of_a_package_directory_whose_name_holds_a_percent_encoded_space_to_its_path_as_written {
        let directory = "a%20b";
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

#[server(name = TwoBraces, prefix = "/literal-paths", endpoint = "two{a}/more{b}", server = leptos_ntex_unofficial::NtexServerFnBackend)]
async fn two_braces() -> Result<String, ServerFnError> {
    Ok("two{a}/more{b}".to_owned())
}

#[server(name = WithoutALeadingSlash, prefix = "literal-paths", endpoint = "bare", server = leptos_ntex_unofficial::NtexServerFnBackend)]
async fn without_a_leading_slash() -> Result<String, ServerFnError> {
    Ok("bare".to_owned())
}

#[server(name = EncodedSpace, prefix = "/literal-paths", endpoint = "a%20b", server = leptos_ntex_unofficial::NtexServerFnBackend)]
async fn encoded_space() -> Result<String, ServerFnError> {
    Ok("a%20b".to_owned())
}

#[server(name = EncodedSlash, prefix = "/literal-paths", endpoint = "s%2Fd", server = leptos_ntex_unofficial::NtexServerFnBackend)]
async fn encoded_slash() -> Result<String, ServerFnError> {
    Ok("s%2Fd".to_owned())
}

#[server(name = EncodedPercentSign, prefix = "/literal-paths", endpoint = "p%25q", server = leptos_ntex_unofficial::NtexServerFnBackend)]
async fn encoded_percent_sign() -> Result<String, ServerFnError> {
    Ok("p%25q".to_owned())
}

#[server(name = EncodedBrace, prefix = "/literal-paths", endpoint = "b%7Bc", server = leptos_ntex_unofficial::NtexServerFnBackend)]
async fn encoded_brace() -> Result<String, ServerFnError> {
    Ok("b%7Bc".to_owned())
}

#[server(name = EncodedLastStar, prefix = "/literal-paths", endpoint = "t%2A", server = leptos_ntex_unofficial::NtexServerFnBackend)]
async fn encoded_last_star() -> Result<String, ServerFnError> {
    Ok("t%2A".to_owned())
}

#[server(name = EncodedBeyondAscii, prefix = "/literal-paths", endpoint = "caf%C3%A9", server = leptos_ntex_unofficial::NtexServerFnBackend)]
async fn encoded_beyond_ascii() -> Result<String, ServerFnError> {
    Ok("caf%C3%A9".to_owned())
}

#[server(name = LastPercentSign, prefix = "/literal-paths", endpoint = "i%", server = leptos_ntex_unofficial::NtexServerFnBackend)]
async fn last_percent_sign() -> Result<String, ServerFnError> {
    Ok("i%".to_owned())
}

#[server(name = EncodedNonUtf8, prefix = "/literal-paths", endpoint = "n%FF", server = leptos_ntex_unofficial::NtexServerFnBackend)]
async fn encoded_non_utf8() -> Result<String, ServerFnError> {
    Ok("n%FF".to_owned())
}

#[server(name = EncodedPercentSignBeforeHexDigits, prefix = "/literal-paths", endpoint = "m%25FE", server = leptos_ntex_unofficial::NtexServerFnBackend)]
async fn encoded_percent_sign_before_hex_digits() -> Result<String, ServerFnError> {
    Ok("m%25FE".to_owned())
}

#[server(name = EncodedLetter, prefix = "/literal-paths", endpoint = "c%41", server = leptos_ntex_unofficial::NtexServerFnBackend)]
async fn encoded_letter() -> Result<String, ServerFnError> {
    Ok("c%41".to_owned())
}

#[server(name = DecodedLetter, prefix = "/literal-paths", endpoint = "cA", server = leptos_ntex_unofficial::NtexServerFnBackend)]
async fn decoded_letter() -> Result<String, ServerFnError> {
    Ok("cA".to_owned())
}

/// Where [`function_answers`] registers the routes of `leptos_routes`.
#[derive(Clone, Copy, Debug)]
enum Mount {
    /// On the application.
    OnTheApplication,
    /// In `web::scope("/{tenant}")` of the application, as the service of
    /// `leptos_routes_service`, with the default service of the application
    /// as that of the scope too: a scope of ntex does not hand a request that
    /// none of its services take to the default service of the application.
    UnderAScopeWithAParameter,
}

/// The answers of an application with the routes of `leptos_routes` for the
/// server functions of this target and for the listings of an app without
/// routes that exclude `excluded`, registered as `mount` says, and a
/// default service, to a `POST` without arguments of each path of `paths`,
/// spelled with `{` as `%7B` and `}` as `%7D`.
fn function_answers(
    mount: Mount,
    paths: &'static [&'static str],
    excluded: &'static [&'static str],
) -> Vec<(String, Answer)> {
    let answers = built(
        async move {
            let listings = adapter::generate_route_list_with_exclusions(
                || (),
                Some(excluded.iter().map(|path| (*path).to_owned()).collect()),
            );
            let default = || ntex::web::to(|| async { HttpResponse::Ok().body(DEFAULT) });
            let app = match mount {
                Mount::OnTheApplication => App::new().leptos_routes(listings, || ()),
                Mount::UnderAScopeWithAParameter => App::new().service(
                    ntex::web::scope("/{tenant}")
                        .service(leptos_routes_service(listings, || ()))
                        .default_service(default()),
                ),
            };
            test::init_service(app.default_service(default())).await
        },
        move |app| async move {
            let mut answers = Vec::new();
            for path in paths {
                answers.push(answer_to_a_post(&app, path).await);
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

/// What answered `app` to a `POST` without arguments of `path`, spelled
/// with `{` as `%7B` and `}` as `%7D`.
async fn answer_to_a_post<E: std::fmt::Debug + 'static>(
    app: &Pipeline<Request, Response, E>,
    path: &str,
) -> Answer {
    let uri = path.replace('{', "%7B").replace('}', "%7D");
    let request = test::TestRequest::with_uri(&uri)
        .method(Method::POST)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .header(header::ACCEPT, "application/json")
        .to_request();
    let response = test::call_service(app, request).await;
    let body = String::from_utf8_lossy(&test::read_body(response).await).into_owned();
    if body == DEFAULT {
        Answer::DefaultService
    } else {
        Answer::Function(body)
    }
}

/// The path of the function of two applications in
/// [`answers_of_two_applications`].
const PATH_OF_TWO_APPLICATIONS: &str = "/literal-paths/a%20b";

/// The answers of two applications of one process to a `POST` without
/// arguments of [`PATH_OF_TWO_APPLICATIONS`], each with the routes of
/// `leptos_routes` for the server functions of this target and for the
/// listings of an app without routes that exclude `first` and `second`, and
/// a default service. The first application is built before the second, and
/// both before the first request; the request to the first is sent first.
fn answers_of_two_applications(
    first: &'static [&'static str],
    second: &'static [&'static str],
) -> Result<(Answer, Answer), String> {
    let application = |excluded: &'static [&'static str]| {
        let listings = adapter::generate_route_list_with_exclusions(
            || (),
            Some(excluded.iter().map(|path| (*path).to_owned()).collect()),
        );
        test::init_service(
            App::new()
                .leptos_routes(listings, || ())
                .default_service(ntex::web::to(|| async { HttpResponse::Ok().body(DEFAULT) })),
        )
    };
    built(
        async move {
            let first = application(first).await;
            let second = application(second).await;
            (first, second)
        },
        |(first, second)| async move {
            (
                answer_to_a_post(&first, PATH_OF_TWO_APPLICATIONS).await,
                answer_to_a_post(&second, PATH_OF_TWO_APPLICATIONS).await,
            )
        },
    )
}

/// `answers` with each path and each body owned.
fn function_answered(answers: &[(&str, &str)]) -> Vec<(String, Answer)> {
    answers
        .iter()
        .map(|(path, body)| ((*path).to_owned(), Answer::Function((*body).to_owned())))
        .collect()
}

lets_expect! {
    expect(function_answers(mount, paths, excluded)) as the_answers_to_the_paths_of_server_functions {
        let mount = Mount::OnTheApplication;
        let excluded: &[&str] = &[];
        let paths: &[&str] = &[
            "/literal-paths/tail*",
            "/literal-paths/dot.s*",
            "/literal-paths/seg{x}",
            "/literal-paths/open{",
            "/literal-paths/{rest}*",
            "/literal-paths/two{a}/more{b}",
            "/literal-paths/bare",
        ];

        to are_those_of_the_function_of_each_path {
            equal(function_answered(&[
                ("/literal-paths/tail*", "\"tail*\""),
                ("/literal-paths/dot.s*", "\"dot.s*\""),
                ("/literal-paths/seg{x}", "\"seg{x}\""),
                ("/literal-paths/open{", "\"open{\""),
                ("/literal-paths/{rest}*", "\"{rest}*\""),
                ("/literal-paths/two{a}/more{b}", "\"two{a}/more{b}\""),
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
                "/literal-paths/twoX/moreY",
                "/literal-paths/two{a}/more",
                "/literal-paths/anything/deep",
                "/literal-paths/x",
            ];
            to are_those_of_the_default_service { each_answered_by(Answer::DefaultService) }
        }

        when the_paths_are_paths_of_functions_with_percent_signs {
            let paths: &[&str] = &[
                "/literal-paths/a%20b",
                "/literal-paths/s%2Fd",
                "/literal-paths/p%25q",
                "/literal-paths/b%7Bc",
                "/literal-paths/t%2A",
                "/literal-paths/caf%C3%A9",
                "/literal-paths/i%",
                "/literal-paths/m%25FE",
            ];
            to are_those_of_the_function_of_each_path {
                equal(function_answered(&[
                    ("/literal-paths/a%20b", "\"a%20b\""),
                    ("/literal-paths/s%2Fd", "\"s%2Fd\""),
                    ("/literal-paths/p%25q", "\"p%25q\""),
                    ("/literal-paths/b%7Bc", "\"b%7Bc\""),
                    ("/literal-paths/t%2A", "\"t%2A\""),
                    ("/literal-paths/caf%C3%A9", "\"caf%C3%A9\""),
                    ("/literal-paths/i%", "\"i%\""),
                    ("/literal-paths/m%25FE", "\"m%25FE\""),
                ]))
            }
        }
        when the_paths_write_as_a_triple_an_octet_that_the_path_of_a_function_writes_after_an_encoded_percent_sign {
            let paths: &[&str] = &["/literal-paths/m%FE", "/literal-paths/m%fe"];
            to are_those_of_the_default_service { each_answered_by(Answer::DefaultService) }
        }
        when the_routes_are_under_a_scope_with_a_parameter {
            let mount = Mount::UnderAScopeWithAParameter;
            let paths: &[&str] = &["/x/literal-paths/m%25FE", "/m%FE/literal-paths/m%25FE"];
            to are_those_of_the_function_of_each_path_whatever_segment_the_parameter_takes {
                equal(function_answered(&[
                    ("/x/literal-paths/m%25FE", "\"m%25FE\""),
                    ("/m%FE/literal-paths/m%25FE", "\"m%25FE\""),
                ]))
            }

            when the_paths_write_as_a_triple_an_octet_that_the_path_of_a_function_writes_after_an_encoded_percent_sign {
                let paths: &[&str] = &["/x/literal-paths/m%FE"];
                to are_those_of_the_default_service { each_answered_by(Answer::DefaultService) }
            }
        }
        when the_paths_are_paths_of_functions_that_are_not_utf8_once_percent_decoded {
            let paths: &[&str] = &["/literal-paths/n%FF"];
            to are_those_of_the_default_service { each_answered_by(Answer::DefaultService) }
        }
        when the_paths_spell_the_paths_of_functions_with_percent_signs_otherwise {
            let paths: &[&str] = &[
                "/literal-paths/a%2520b",
                "/literal-paths/s/d",
                "/literal-paths/s%252Fd",
                "/literal-paths/p%2525q",
                "/literal-paths/t%252A",
                "/literal-paths/n%25FF",
            ];
            to are_those_of_the_default_service { each_answered_by(Answer::DefaultService) }
        }
        when two_functions_have_paths_that_are_equal_after_percent_decoding {
            let paths: &[&str] = &["/literal-paths/c%41", "/literal-paths/cA"];
            to are_those_of_the_function_of_the_path_first_in_byte_order {
                equal(function_answered(&[
                    ("/literal-paths/c%41", "\"c%41\""),
                    ("/literal-paths/cA", "\"c%41\""),
                ]))
            }

            when the_path_first_in_byte_order_is_excluded {
                let excluded: &[&str] = &["/literal-paths/c%41"];
                to are_those_of_the_other_function {
                    equal(function_answered(&[
                        ("/literal-paths/c%41", "\"cA\""),
                        ("/literal-paths/cA", "\"cA\""),
                    ]))
                }
            }
            when the_other_path_is_excluded {
                let excluded: &[&str] = &["/literal-paths/cA"];
                to are_those_of_the_function_of_the_path_first_in_byte_order {
                    equal(function_answered(&[
                        ("/literal-paths/c%41", "\"c%41\""),
                        ("/literal-paths/cA", "\"c%41\""),
                    ]))
                }
            }
        }
        when the_paths_of_the_functions_are_excluded_as_they_are_written {
            let excluded: &[&str] = &[
                "/literal-paths/tail*",
                "/literal-paths/dot.s*",
                "/literal-paths/seg{x}",
                "/literal-paths/open{",
                "/literal-paths/{rest}*",
                "/literal-paths/two{a}/more{b}",
                "literal-paths/bare",
                "/literal-paths/a%20b",
                "/literal-paths/s%2Fd",
                "/literal-paths/p%25q",
                "/literal-paths/b%7Bc",
                "/literal-paths/t%2A",
                "/literal-paths/caf%C3%A9",
                "/literal-paths/i%",
                "/literal-paths/n%FF",
                "/literal-paths/c%41",
                "/literal-paths/cA",
            ];
            let paths: &[&str] = &[
                "/literal-paths/tail*",
                "/literal-paths/dot.s*",
                "/literal-paths/seg{x}",
                "/literal-paths/open{",
                "/literal-paths/{rest}*",
                "/literal-paths/two{a}/more{b}",
                "/literal-paths/bare",
                "/literal-paths/a%20b",
                "/literal-paths/s%2Fd",
                "/literal-paths/p%25q",
                "/literal-paths/b%7Bc",
                "/literal-paths/t%2A",
                "/literal-paths/caf%C3%A9",
                "/literal-paths/i%",
                "/literal-paths/c%41",
                "/literal-paths/cA",
            ];
            to are_those_of_the_default_service { each_answered_by(Answer::DefaultService) }
        }
        when the_paths_of_the_functions_are_excluded_in_other_spellings {
            let excluded: &[&str] = &[
                "/literal-paths/{_:tail\\x2A}",
                "/literal-paths/{_:dot\\x2Es\\x2A}",
                "/literal-paths/{_:seg\\x7Bx\\x7D}",
                "/literal-paths/{_:open\\x7B}",
                "/literal-paths/{_:\\x7Brest\\x7D\\x2A}",
                "/literal-paths/{_:two\\x7Ba\\x7D}/{__:more\\x7Bb\\x7D}",
                "/literal-paths/bare",
                "/literal-paths/a b",
                "/literal-paths/s/d",
                "/literal-paths/{_:s\\x2Fd}",
                "/literal-paths/p%q",
                "/literal-paths/b{c",
                "/literal-paths/{_:b\\x7Bc}",
                "/literal-paths/t*",
                "/literal-paths/{_:t\\x2A}",
                "/literal-paths/café",
            ];
            let paths: &[&str] = &[
                "/literal-paths/tail*",
                "/literal-paths/dot.s*",
                "/literal-paths/seg{x}",
                "/literal-paths/open{",
                "/literal-paths/{rest}*",
                "/literal-paths/two{a}/more{b}",
                "/literal-paths/bare",
                "/literal-paths/a%20b",
                "/literal-paths/s%2Fd",
                "/literal-paths/p%25q",
                "/literal-paths/b%7Bc",
                "/literal-paths/t%2A",
                "/literal-paths/caf%C3%A9",
            ];
            to are_those_of_the_function_of_each_path {
                equal(function_answered(&[
                    ("/literal-paths/tail*", "\"tail*\""),
                    ("/literal-paths/dot.s*", "\"dot.s*\""),
                    ("/literal-paths/seg{x}", "\"seg{x}\""),
                    ("/literal-paths/open{", "\"open{\""),
                    ("/literal-paths/{rest}*", "\"{rest}*\""),
                    ("/literal-paths/two{a}/more{b}", "\"two{a}/more{b}\""),
                    ("/literal-paths/bare", "\"bare\""),
                    ("/literal-paths/a%20b", "\"a%20b\""),
                    ("/literal-paths/s%2Fd", "\"s%2Fd\""),
                    ("/literal-paths/p%25q", "\"p%25q\""),
                    ("/literal-paths/b%7Bc", "\"b%7Bc\""),
                    ("/literal-paths/t%2A", "\"t%2A\""),
                    ("/literal-paths/caf%C3%A9", "\"caf%C3%A9\""),
                ]))
            }
        }
    }

    // An exclusion belongs to the listings of the call that registers the
    // routes, while the registry of server functions belongs to the process.
    expect(answers_of_two_applications(first, second)) as the_answers_of_two_applications_of_one_process_to_the_path_of_a_server_function {
        let first: &'static [&'static str] = &[];
        let second: &'static [&'static str] = &[];
        let function = Answer::Function("\"a%20b\"".to_owned());

        to are_those_of_the_function_in_each { equal(Ok((function.clone(), function.clone()))) }

        when the_listings_of_the_first_exclude_the_path {
            let first: &'static [&'static str] = &["/literal-paths/a%20b"];
            to are_the_default_service_of_the_first_and_the_function_in_the_second {
                equal(Ok((Answer::DefaultService, function.clone())))
            }
        }
        when the_listings_of_the_second_exclude_the_path {
            let second: &'static [&'static str] = &["/literal-paths/a%20b"];
            to are_the_function_in_the_first_and_the_default_service_of_the_second {
                equal(Ok((function.clone(), Answer::DefaultService)))
            }
        }
    }
}
