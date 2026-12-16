//! What `register_explicit` does for an application that registers a server
//! function itself: the function is listed by `server_fn_paths` once at its
//! path and method, and serves them.
//!
//! The registry of server functions is one per process, and a listing is
//! exact only in a process where nothing else registers, so each case runs
//! in a fresh child process: the parent re-executes this binary with the role
//! [`process_role`] and the name of the case, and the child makes the
//! registrations of the case and reports the listings that it read through
//! `support::server_fns::served`, one for each reading.
//!
//! [`Declared`], [`PairedPost`] and [`PairedGet`] are the functions of this
//! binary that the `#[server]` macro declares; the other functions implement
//! `ServerFn` by hand and are not in the `inventory` registry. Each entry
//! that the pair of the function held before the call meets each function of
//! another method at its path: none, a registered one and a declared one. A
//! function of `GET` takes one case, as the registry compares methods only
//! for equality. Each case runs also with a reading of the listing right
//! before the call.

mod support;

use leptos_ntex_unofficial as adapter;

use adapter::register_explicit;
use leptos::prelude::*;
use lets_expect::*;
use server_fn::ServerFn;
use server_fn::codec::{GetUrl, PostUrl};
use support::{process, server_fns::served};

#[server(name = Declared, prefix = "/registration", endpoint = "declared", server = adapter::NtexServerFnBackend)]
async fn declared() -> Result<String, ServerFnError> {
    Ok("declared".into())
}

#[server(name = PairedPost, prefix = "/registration", endpoint = "paired", server = adapter::NtexServerFnBackend)]
async fn paired_post() -> Result<String, ServerFnError> {
    Ok("paired POST".into())
}

#[server(name = PairedGet, prefix = "/registration", endpoint = "paired", input = server_fn::codec::GetUrl, server = adapter::NtexServerFnBackend)]
async fn paired_get() -> Result<String, ServerFnError> {
    Ok("paired GET".into())
}

/// Declares `$name`, which implements `ServerFn` by hand: a function at
/// `$path` whose input codec `$codec` gives its method, and that answers
/// `$answer`.
macro_rules! by_hand {
    ($(#[$doc:meta])* $name:ident, $path:literal, $codec:ty, $answer:literal) => {
        $(#[$doc])*
        #[derive(Clone, server_fn::serde::Serialize, server_fn::serde::Deserialize)]
        #[serde(crate = "server_fn::serde")]
        struct $name {}

        impl ServerFn for $name {
            const PATH: &'static str = $path;
            type Client = <Declared as ServerFn>::Client;
            type Server = <Declared as ServerFn>::Server;
            type Protocol = server_fn::Http<$codec, server_fn::codec::Json>;
            type Output = String;
            type Error = ServerFnError;
            type InputStreamError = ServerFnError;
            type OutputStreamError = ServerFnError;

            async fn run_body(self) -> Result<String, ServerFnError> {
                Ok($answer.into())
            }
        }
    };
}

by_hand!(
    /// A function of `POST` at a path that no declaration takes.
    Added,
    "/registration/added",
    PostUrl,
    "added"
);
by_hand!(
    /// Another function at the path and method of [`Added`].
    Later,
    "/registration/added",
    PostUrl,
    "registered later"
);
by_hand!(
    /// A function of `GET` at the path of [`Added`].
    OtherMethod,
    "/registration/added",
    GetUrl,
    "takes GET"
);
by_hand!(
    /// Another function at the path and method of [`OtherMethod`].
    LaterGet,
    "/registration/added",
    GetUrl,
    "registered later for GET"
);
by_hand!(
    /// Another function at the path and method of [`Declared`].
    OverDeclared,
    "/registration/declared",
    PostUrl,
    "registered over the declaration"
);
by_hand!(
    /// A function of `GET` at the path of [`Declared`].
    BesideDeclared,
    "/registration/declared",
    GetUrl,
    "beside the declaration"
);
by_hand!(
    /// Another function at the path and method of [`PairedPost`].
    OverPaired,
    "/registration/paired",
    PostUrl,
    "registered over the paired declaration"
);
by_hand!(
    /// Another function at the path and method of [`PairedPost`] and [`OverPaired`].
    LaterOverPaired,
    "/registration/paired",
    PostUrl,
    "registered later over the paired declaration"
);

/// The route pattern of `handle_server_fns` in the listings of this spec.
const PATTERN: &str = "/registration/{tail}*";

/// A line of [`served`]: a function that `server_fn_paths` lists, and the
/// answer of `handle_server_fns` to a request of its path and method. The
/// child reports it with `Text` as `String`, and a leaf writes it with
/// `Text` as `&str`, whose `Debug` form is the same.
#[derive(Debug, PartialEq)]
struct Served<Text> {
    path: &'static str,
    method: Text,
    status: u16,
    body: Text,
}

/// The line of [`served`] for [`Declared`] as its declaration serves it.
const DECLARED: Served<&str> = Served {
    path: "/registration/declared",
    method: "POST",
    status: 200,
    body: "\"declared\"",
};
/// The line of [`served`] for [`PairedGet`] as its declaration serves it.
const PAIRED_GET: Served<&str> = Served {
    path: "/registration/paired",
    method: "GET",
    status: 200,
    body: "\"paired GET\"",
};
/// The line of [`served`] for [`PairedPost`] as its declaration serves it.
const PAIRED_POST: Served<&str> = Served {
    path: "/registration/paired",
    method: "POST",
    status: 200,
    body: "\"paired POST\"",
};

/// The lines of [`served`] for [`PATTERN`].
fn read_served() -> Vec<Served<String>> {
    served(PATTERN)
        .into_iter()
        .map(|(path, method, status, body)| Served {
            path,
            method,
            status,
            body,
        })
        .collect()
}

/// The registrations of `case`, in their order; the last is the call.
fn registrations(case: &str) -> Vec<fn()> {
    match case {
        "a new path" => vec![register_explicit::<Added>],
        "beside a registered function of another method" => {
            vec![register_explicit::<OtherMethod>, register_explicit::<Added>]
        }
        "beside a declared function of another method" => vec![register_explicit::<BesideDeclared>],
        "the declared type over its declaration" => vec![register_explicit::<Declared>],
        "the declared type over its declaration beside a registered function of another method" => {
            vec![
                register_explicit::<BesideDeclared>,
                register_explicit::<Declared>,
            ]
        }
        "the declared type over its declaration beside a declared function of another method" => {
            vec![register_explicit::<PairedPost>]
        }
        "over a declaration" => vec![register_explicit::<OverDeclared>],
        "over a declaration beside a registered function of another method" => {
            vec![
                register_explicit::<BesideDeclared>,
                register_explicit::<OverDeclared>,
            ]
        }
        "over a declaration beside a declared function of another method" => {
            vec![register_explicit::<OverPaired>]
        }
        "the same type again" => vec![register_explicit::<Added>, register_explicit::<Added>],
        "the same type again beside a registered function of another method" => vec![
            register_explicit::<OtherMethod>,
            register_explicit::<Added>,
            register_explicit::<Added>,
        ],
        "the same type again beside a declared function of another method" => {
            vec![
                register_explicit::<OverPaired>,
                register_explicit::<OverPaired>,
            ]
        }
        "over another type" => vec![register_explicit::<Added>, register_explicit::<Later>],
        "over another type beside a registered function of another method" => vec![
            register_explicit::<OtherMethod>,
            register_explicit::<Added>,
            register_explicit::<Later>,
        ],
        "over another type beside a declared function of another method" => {
            vec![
                register_explicit::<OverPaired>,
                register_explicit::<LaterOverPaired>,
            ]
        }
        "over another type of GET" => {
            vec![
                register_explicit::<OtherMethod>,
                register_explicit::<LaterGet>,
            ]
        }
        _ => panic!("this spec has no case named {case}"),
    }
}

/// Makes the registrations of `case` and reports the listings of [`served`]
/// that it read: right before the call when `case` ends with
/// `", after a reading"`, and after the call.
fn scenario(case: &str) {
    let (case, read_before) = match case.strip_suffix(", after a reading") {
        Some(case) => (case, true),
        None => (case, false),
    };
    let mut registrations = registrations(case);
    let call = registrations.pop().expect("each case makes the call");
    for registration in registrations {
        registration();
    }
    let mut listings = Vec::new();
    if read_before {
        listings.push(read_served());
    }
    call();
    listings.push(read_served());
    process::observed(listings);
}

/// The role of a child process.
#[test]
fn process_role() {
    process::play(scenario);
}

lets_expect! {
    expect(process::fresh("process_role", case)) as a_function_registered_explicitly {
        let case = "a new path";

        to is_listed_once_and_served_beside_the_declared_function {
            have(observation) equal(format!("{:?}", [[
                Served { path: "/registration/added", method: "POST", status: 200, body: "\"added\"" },
                DECLARED,
                PAIRED_GET,
                PAIRED_POST,
            ]]))
        }

        when the_registry_was_read_before_the_call {
            let case = "a new path, after a reading";

            to is_listed_once_and_served_beside_the_declared_function {
                have(observation) equal(format!("{:?}", [
                    vec![DECLARED, PAIRED_GET, PAIRED_POST],
                    vec![
                        Served { path: "/registration/added", method: "POST", status: 200, body: "\"added\"" },
                        DECLARED,
                        PAIRED_GET,
                        PAIRED_POST,
                    ],
                ]))
            }
        }

        when the_path_has_a_registered_function_of_another_method {
            let case = "beside a registered function of another method";

            to is_listed_and_served_beside_it {
                have(observation) equal(format!("{:?}", [[
                    Served { path: "/registration/added", method: "GET", status: 200, body: "\"takes GET\"" },
                    Served { path: "/registration/added", method: "POST", status: 200, body: "\"added\"" },
                    DECLARED,
                    PAIRED_GET,
                    PAIRED_POST,
                ]]))
            }

            when the_registry_was_read_before_the_call {
                let case = "beside a registered function of another method, after a reading";

                to is_listed_and_served_beside_it {
                    have(observation) equal(format!("{:?}", [
                        vec![
                            Served { path: "/registration/added", method: "GET", status: 200, body: "\"takes GET\"" },
                            DECLARED,
                            PAIRED_GET,
                            PAIRED_POST,
                        ],
                        vec![
                            Served { path: "/registration/added", method: "GET", status: 200, body: "\"takes GET\"" },
                            Served { path: "/registration/added", method: "POST", status: 200, body: "\"added\"" },
                            DECLARED,
                            PAIRED_GET,
                            PAIRED_POST,
                        ],
                    ]))
                }
            }
        }

        when the_path_has_a_declared_function_of_another_method {
            let case = "beside a declared function of another method";

            to is_listed_and_served_beside_it {
                have(observation) equal(format!("{:?}", [[
                    Served { path: "/registration/declared", method: "GET", status: 200, body: "\"beside the declaration\"" },
                    DECLARED,
                    PAIRED_GET,
                    PAIRED_POST,
                ]]))
            }

            when the_registry_was_read_before_the_call {
                let case = "beside a declared function of another method, after a reading";

                to is_listed_and_served_beside_it {
                    have(observation) equal(format!("{:?}", [
                        vec![DECLARED, PAIRED_GET, PAIRED_POST],
                        vec![
                            Served { path: "/registration/declared", method: "GET", status: 200, body: "\"beside the declaration\"" },
                            DECLARED,
                            PAIRED_GET,
                            PAIRED_POST,
                        ],
                    ]))
                }
            }
        }

        when it_is_the_declared_function_itself {
            let case = "the declared type over its declaration";

            to is_listed_once_and_served_as_declared {
                have(observation) equal(format!("{:?}", [[DECLARED, PAIRED_GET, PAIRED_POST]]))
            }

            when the_registry_was_read_before_the_call {
                let case = "the declared type over its declaration, after a reading";

                to is_listed_once_and_served_as_declared {
                    have(observation) equal(format!("{:?}", [
                        vec![DECLARED, PAIRED_GET, PAIRED_POST],
                        vec![DECLARED, PAIRED_GET, PAIRED_POST],
                    ]))
                }
            }

            when the_path_has_a_registered_function_of_another_method {
                let case = "the declared type over its declaration beside a registered function of another method";

                to leaves_the_function_of_the_other_method {
                    have(observation) equal(format!("{:?}", [[
                        Served { path: "/registration/declared", method: "GET", status: 200, body: "\"beside the declaration\"" },
                        DECLARED,
                        PAIRED_GET,
                        PAIRED_POST,
                    ]]))
                }

                when the_registry_was_read_before_the_call {
                    let case = "the declared type over its declaration beside a registered function of another method, after a reading";

                    to leaves_the_function_of_the_other_method {
                        have(observation) equal(format!("{:?}", [
                            vec![
                                Served { path: "/registration/declared", method: "GET", status: 200, body: "\"beside the declaration\"" },
                                DECLARED,
                                PAIRED_GET,
                                PAIRED_POST,
                            ],
                            vec![
                                Served { path: "/registration/declared", method: "GET", status: 200, body: "\"beside the declaration\"" },
                                DECLARED,
                                PAIRED_GET,
                                PAIRED_POST,
                            ],
                        ]))
                    }
                }
            }

            when the_path_has_a_declared_function_of_another_method {
                let case = "the declared type over its declaration beside a declared function of another method";

                to leaves_the_function_of_the_other_method {
                    have(observation) equal(format!("{:?}", [[DECLARED, PAIRED_GET, PAIRED_POST]]))
                }

                when the_registry_was_read_before_the_call {
                    let case = "the declared type over its declaration beside a declared function of another method, after a reading";

                    to leaves_the_function_of_the_other_method {
                        have(observation) equal(format!("{:?}", [
                            vec![DECLARED, PAIRED_GET, PAIRED_POST],
                            vec![DECLARED, PAIRED_GET, PAIRED_POST],
                        ]))
                    }
                }
            }
        }

        when another_declared_function_takes_its_path_and_method {
            let case = "over a declaration";

            to is_the_one_listed_and_served_there {
                have(observation) equal(format!("{:?}", [[
                    Served { path: "/registration/declared", method: "POST", status: 200, body: "\"registered over the declaration\"" },
                    PAIRED_GET,
                    PAIRED_POST,
                ]]))
            }

            when the_registry_was_read_before_the_call {
                let case = "over a declaration, after a reading";

                to is_the_one_listed_and_served_there {
                    have(observation) equal(format!("{:?}", [
                        vec![DECLARED, PAIRED_GET, PAIRED_POST],
                        vec![
                            Served { path: "/registration/declared", method: "POST", status: 200, body: "\"registered over the declaration\"" },
                            PAIRED_GET,
                            PAIRED_POST,
                        ],
                    ]))
                }
            }

            when the_path_has_a_registered_function_of_another_method {
                let case = "over a declaration beside a registered function of another method";

                to leaves_the_function_of_the_other_method {
                    have(observation) equal(format!("{:?}", [[
                        Served { path: "/registration/declared", method: "GET", status: 200, body: "\"beside the declaration\"" },
                        Served { path: "/registration/declared", method: "POST", status: 200, body: "\"registered over the declaration\"" },
                        PAIRED_GET,
                        PAIRED_POST,
                    ]]))
                }

                when the_registry_was_read_before_the_call {
                    let case = "over a declaration beside a registered function of another method, after a reading";

                    to leaves_the_function_of_the_other_method {
                        have(observation) equal(format!("{:?}", [
                            vec![
                                Served { path: "/registration/declared", method: "GET", status: 200, body: "\"beside the declaration\"" },
                                DECLARED,
                                PAIRED_GET,
                                PAIRED_POST,
                            ],
                            vec![
                                Served { path: "/registration/declared", method: "GET", status: 200, body: "\"beside the declaration\"" },
                                Served { path: "/registration/declared", method: "POST", status: 200, body: "\"registered over the declaration\"" },
                                PAIRED_GET,
                                PAIRED_POST,
                            ],
                        ]))
                    }
                }
            }

            when the_path_has_a_declared_function_of_another_method {
                let case = "over a declaration beside a declared function of another method";

                to leaves_the_function_of_the_other_method {
                    have(observation) equal(format!("{:?}", [[
                        DECLARED,
                        PAIRED_GET,
                        Served { path: "/registration/paired", method: "POST", status: 200, body: "\"registered over the paired declaration\"" },
                    ]]))
                }

                when the_registry_was_read_before_the_call {
                    let case = "over a declaration beside a declared function of another method, after a reading";

                    to leaves_the_function_of_the_other_method {
                        have(observation) equal(format!("{:?}", [
                            vec![DECLARED, PAIRED_GET, PAIRED_POST],
                            vec![
                                DECLARED,
                                PAIRED_GET,
                                Served { path: "/registration/paired", method: "POST", status: 200, body: "\"registered over the paired declaration\"" },
                            ],
                        ]))
                    }
                }
            }
        }

        when its_type_was_registered_before {
            let case = "the same type again";

            to is_listed_once_and_served {
                have(observation) equal(format!("{:?}", [[
                    Served { path: "/registration/added", method: "POST", status: 200, body: "\"added\"" },
                    DECLARED,
                    PAIRED_GET,
                    PAIRED_POST,
                ]]))
            }

            when the_registry_was_read_before_the_call {
                let case = "the same type again, after a reading";

                to is_listed_once_and_served {
                    have(observation) equal(format!("{:?}", [
                        vec![
                            Served { path: "/registration/added", method: "POST", status: 200, body: "\"added\"" },
                            DECLARED,
                            PAIRED_GET,
                            PAIRED_POST,
                        ],
                        vec![
                            Served { path: "/registration/added", method: "POST", status: 200, body: "\"added\"" },
                            DECLARED,
                            PAIRED_GET,
                            PAIRED_POST,
                        ],
                    ]))
                }
            }

            when the_path_has_a_registered_function_of_another_method {
                let case = "the same type again beside a registered function of another method";

                to leaves_the_function_of_the_other_method {
                    have(observation) equal(format!("{:?}", [[
                        Served { path: "/registration/added", method: "GET", status: 200, body: "\"takes GET\"" },
                        Served { path: "/registration/added", method: "POST", status: 200, body: "\"added\"" },
                        DECLARED,
                        PAIRED_GET,
                        PAIRED_POST,
                    ]]))
                }

                when the_registry_was_read_before_the_call {
                    let case = "the same type again beside a registered function of another method, after a reading";

                    to leaves_the_function_of_the_other_method {
                        have(observation) equal(format!("{:?}", [
                            vec![
                                Served { path: "/registration/added", method: "GET", status: 200, body: "\"takes GET\"" },
                                Served { path: "/registration/added", method: "POST", status: 200, body: "\"added\"" },
                                DECLARED,
                                PAIRED_GET,
                                PAIRED_POST,
                            ],
                            vec![
                                Served { path: "/registration/added", method: "GET", status: 200, body: "\"takes GET\"" },
                                Served { path: "/registration/added", method: "POST", status: 200, body: "\"added\"" },
                                DECLARED,
                                PAIRED_GET,
                                PAIRED_POST,
                            ],
                        ]))
                    }
                }
            }

            when the_path_has_a_declared_function_of_another_method {
                let case = "the same type again beside a declared function of another method";

                to leaves_the_function_of_the_other_method {
                    have(observation) equal(format!("{:?}", [[
                        DECLARED,
                        PAIRED_GET,
                        Served { path: "/registration/paired", method: "POST", status: 200, body: "\"registered over the paired declaration\"" },
                    ]]))
                }

                when the_registry_was_read_before_the_call {
                    let case = "the same type again beside a declared function of another method, after a reading";

                    to leaves_the_function_of_the_other_method {
                        have(observation) equal(format!("{:?}", [
                            vec![
                                DECLARED,
                                PAIRED_GET,
                                Served { path: "/registration/paired", method: "POST", status: 200, body: "\"registered over the paired declaration\"" },
                            ],
                            vec![
                                DECLARED,
                                PAIRED_GET,
                                Served { path: "/registration/paired", method: "POST", status: 200, body: "\"registered over the paired declaration\"" },
                            ],
                        ]))
                    }
                }
            }
        }

        when another_registered_type_takes_its_path_and_method {
            let case = "over another type";

            to is_the_one_listed_and_served_there {
                have(observation) equal(format!("{:?}", [[
                    Served { path: "/registration/added", method: "POST", status: 200, body: "\"registered later\"" },
                    DECLARED,
                    PAIRED_GET,
                    PAIRED_POST,
                ]]))
            }

            when the_registry_was_read_before_the_call {
                let case = "over another type, after a reading";

                to is_the_one_listed_and_served_there {
                    have(observation) equal(format!("{:?}", [
                        vec![
                            Served { path: "/registration/added", method: "POST", status: 200, body: "\"added\"" },
                            DECLARED,
                            PAIRED_GET,
                            PAIRED_POST,
                        ],
                        vec![
                            Served { path: "/registration/added", method: "POST", status: 200, body: "\"registered later\"" },
                            DECLARED,
                            PAIRED_GET,
                            PAIRED_POST,
                        ],
                    ]))
                }
            }

            when the_path_has_a_registered_function_of_another_method {
                let case = "over another type beside a registered function of another method";

                to leaves_the_function_of_the_other_method {
                    have(observation) equal(format!("{:?}", [[
                        Served { path: "/registration/added", method: "GET", status: 200, body: "\"takes GET\"" },
                        Served { path: "/registration/added", method: "POST", status: 200, body: "\"registered later\"" },
                        DECLARED,
                        PAIRED_GET,
                        PAIRED_POST,
                    ]]))
                }

                when the_registry_was_read_before_the_call {
                    let case = "over another type beside a registered function of another method, after a reading";

                    to leaves_the_function_of_the_other_method {
                        have(observation) equal(format!("{:?}", [
                            vec![
                                Served { path: "/registration/added", method: "GET", status: 200, body: "\"takes GET\"" },
                                Served { path: "/registration/added", method: "POST", status: 200, body: "\"added\"" },
                                DECLARED,
                                PAIRED_GET,
                                PAIRED_POST,
                            ],
                            vec![
                                Served { path: "/registration/added", method: "GET", status: 200, body: "\"takes GET\"" },
                                Served { path: "/registration/added", method: "POST", status: 200, body: "\"registered later\"" },
                                DECLARED,
                                PAIRED_GET,
                                PAIRED_POST,
                            ],
                        ]))
                    }
                }
            }

            when the_path_has_a_declared_function_of_another_method {
                let case = "over another type beside a declared function of another method";

                to leaves_the_function_of_the_other_method {
                    have(observation) equal(format!("{:?}", [[
                        DECLARED,
                        PAIRED_GET,
                        Served { path: "/registration/paired", method: "POST", status: 200, body: "\"registered later over the paired declaration\"" },
                    ]]))
                }

                when the_registry_was_read_before_the_call {
                    let case = "over another type beside a declared function of another method, after a reading";

                    to leaves_the_function_of_the_other_method {
                        have(observation) equal(format!("{:?}", [
                            vec![
                                DECLARED,
                                PAIRED_GET,
                                Served { path: "/registration/paired", method: "POST", status: 200, body: "\"registered over the paired declaration\"" },
                            ],
                            vec![
                                DECLARED,
                                PAIRED_GET,
                                Served { path: "/registration/paired", method: "POST", status: 200, body: "\"registered later over the paired declaration\"" },
                            ],
                        ]))
                    }
                }
            }

            when it_takes_get {
                let case = "over another type of GET";

                to is_the_one_listed_and_served_there {
                    have(observation) equal(format!("{:?}", [[
                        Served { path: "/registration/added", method: "GET", status: 200, body: "\"registered later for GET\"" },
                        DECLARED,
                        PAIRED_GET,
                        PAIRED_POST,
                    ]]))
                }

                when the_registry_was_read_before_the_call {
                    let case = "over another type of GET, after a reading";

                    to is_the_one_listed_and_served_there {
                        have(observation) equal(format!("{:?}", [
                            vec![
                                Served { path: "/registration/added", method: "GET", status: 200, body: "\"takes GET\"" },
                                DECLARED,
                                PAIRED_GET,
                                PAIRED_POST,
                            ],
                            vec![
                                Served { path: "/registration/added", method: "GET", status: 200, body: "\"registered later for GET\"" },
                                DECLARED,
                                PAIRED_GET,
                                PAIRED_POST,
                            ],
                        ]))
                    }
                }
            }
        }
    }
}
