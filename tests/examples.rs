//! The examples answer on a real connection what their text says.
//!
//! The `main` of an example binds 127.0.0.1:3000 and passes the listener to
//! its `serve`, which builds the System, serves the application and does not
//! return while the server runs. A leaf starts a child process in the role
//! [`example_role`], which binds a port of its own, sends its address and
//! calls the `serve` of the example of its case. The leaf sends one request
//! on a connection to that address, reads the response and kills the child.

mod support;

use leptos_ntex_unofficial as adapter;

use lets_expect::*;
use std::net::{SocketAddr, TcpListener};
use support::{
    http::Call,
    process,
    root::TempRoot,
    wire::{self, Framing, TcpPeer, Version},
};

#[allow(
    dead_code,
    clippy::disallowed_methods,
    reason = "a child runs the example from its serve, which builds the System of the example; main binds port 3000 and is not called"
)]
#[path = "../examples/basic.rs"]
mod basic;

#[cfg(feature = "cookie")]
#[allow(
    dead_code,
    clippy::disallowed_methods,
    reason = "a child runs the example from its serve, which builds the System of the example; main binds port 3000 and is not called"
)]
#[path = "../examples/auth_extractor.rs"]
mod auth_extractor;

#[allow(
    dead_code,
    clippy::disallowed_methods,
    reason = "a child runs the example from its serve, which builds the System of the example; main binds port 3000 and is not called"
)]
#[path = "../examples/isr_startup.rs"]
mod isr_startup;

/// An example, with the arguments of its command line.
#[derive(Clone, Copy, Debug)]
enum Example {
    Basic,
    #[cfg(feature = "cookie")]
    AuthExtractor,
    IsrStartup(Mode),
}

/// The mode that the arguments of `isr_startup` choose.
#[derive(Clone, Copy, Debug)]
enum Mode {
    Live,
    Prebuilt,
    Bounded,
}

impl Example {
    /// The case of the child that serves it: the name of the example, then
    /// its arguments after the site root, which `isr_startup` takes from
    /// [`process::place`].
    fn case(self) -> &'static str {
        match self {
            Self::Basic => "basic",
            #[cfg(feature = "cookie")]
            Self::AuthExtractor => "auth_extractor",
            Self::IsrStartup(Mode::Live) => "isr_startup",
            Self::IsrStartup(Mode::Prebuilt) => "isr_startup --prebuilt",
            Self::IsrStartup(Mode::Bounded) => "isr_startup --bounded",
        }
    }
}

/// Sends the address of a port of its own and serves on it the example of
/// `case`; fails when the example stops serving.
fn serve_example(case: &str) {
    let (example, arguments) = case.split_once(' ').unwrap_or((case, ""));
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind a port of the loopback");
    process::sent(
        listener
            .local_addr()
            .expect("the address of a bound listener"),
    );
    let served = match example {
        "basic" => basic::serve(listener),
        #[cfg(feature = "cookie")]
        "auth_extractor" => auth_extractor::serve(listener),
        "isr_startup" => {
            let site_root = process::place()
                .into_os_string()
                .into_string()
                .expect("the site root is UTF-8");
            isr_startup::serve(
                listener,
                std::iter::once(site_root)
                    .chain(arguments.split_whitespace().map(str::to_owned))
                    .collect(),
            )
        }
        other => panic!("this spec has no example named {other}"),
    };
    panic!("{example} stopped serving: {served:?}");
}

/// The role of a child process.
#[test]
fn example_role() {
    process::play(serve_example);
}

/// What a client reads on a connection to a running example.
#[derive(Debug)]
struct Answer {
    status: u16,
    body: String,
    /// The values of the `x-isr-value` lines of the head, in order.
    isr_values: Vec<String>,
}

/// The answer of `example`, served in a child with an empty site root, to
/// `call`.
fn answer(example: Example, call: &Call) -> Answer {
    let site = TempRoot::new("example");
    let mut holder = process::held_in(site.path(), "example_role", example.case());
    let line = holder
        .received("sends the address of its listener")
        .unwrap_or_else(|why| panic!("{why}"));
    let address: SocketAddr = line.parse().unwrap_or_else(|error| {
        holder.refuse(format!("sent {line:?}, which is not an address: {error}"))
    });
    let call = call.clone().header("host", address.to_string());
    let mut peer = TcpPeer::connect(address);
    if let Err(taken) = peer.send(&wire::request(
        &call,
        Version::Http11,
        Framing::ContentLength,
    )) {
        holder.refuse(format!("took {taken} bytes of the request"));
    }
    let wire::Framed { head, body } = peer.response(&call);
    holder.kill();
    let body = match body {
        wire::Body::Complete(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        // The status forbids a body.
        wire::Body::Forbidden => String::new(),
    };
    Answer {
        status: head.status,
        isr_values: head.lines("x-isr-value"),
        body,
    }
}

/// The body contains `expected`.
fn contain(expected: &'static str) -> impl Fn(&String) -> AssertionResult {
    move |body| {
        if body.contains(expected) {
            Ok(())
        } else {
            Err(AssertionError::new(vec![format!(
                "expected the body to contain {expected:?}, got {body:?}"
            )]))
        }
    }
}

/// The names of the files of the directory `examples/`, sorted.
fn example_files() -> Vec<String> {
    let directory = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("examples");
    let mut names: Vec<String> = std::fs::read_dir(directory)
        .expect("read the directory of the examples")
        .map(|entry| {
            entry
                .expect("an entry of the directory of the examples")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    names.sort();
    names
}

lets_expect! {
    // A new example without leaves in this file fails this leaf.
    expect(example_files()) as the_directory_of_the_examples {
        to holds_the_examples_that_this_spec_runs {
            equal(vec![
                "auth_extractor.rs".to_owned(),
                "basic.rs".to_owned(),
                "isr_startup.rs".to_owned(),
            ])
        }
    }

    expect(answer(Example::Basic, &call)) as the_basic_example {
        let call = Call::get("/");
        to renders_the_home_page_with_its_title {
            have(status) equal(200),
            have(&body) contain("<title>Leptos + ntex</title>"),
            have(&body) contain("<h1>Leptos over ntex</h1>")
        }
        when the_about_page_is_requested {
            let call = Call::get("/about");
            to renders_the_about_page_with_its_title {
                have(status) equal(200),
                have(&body) contain("<title>About</title>"),
                have(&body) contain("<h1>About</h1>")
            }
        }
    }

    // A refresh is the only request of its child: it is accepted when the
    // page was rendered, and its regeneration subscribed, before any request.
    expect(answer(Example::IsrStartup(mode), &call)) as the_isr_startup_example {
        let mode = Mode::Live;
        let call = Call::get("/");
        to serves_the_public_page {
            have(status) equal(200),
            have(&body) contain("Public ISR page"),
            have(&body) contain("Revision 0,"),
            have(isr_values) equal(vec!["revision-0".to_owned(), "public".to_owned()])
        }
        when a_refresh_is_posted {
            let call = Call::post("/refresh").body([Vec::<u8>::new()]);
            to accepts_the_refresh {
                have(status) equal(202),
                have(body) equal("Refresh requested".to_owned())
            }
        }
        when the_site_is_prebuilt {
            let mode = Mode::Prebuilt;
            to renders_the_missing_page_on_demand {
                have(status) equal(200),
                have(&body) contain("Public ISR page"),
                have(&body) contain("Revision 0,"),
                have(isr_values) equal(vec!["revision-0".to_owned(), "public".to_owned()])
            }
            when a_refresh_is_posted {
                let call = Call::post("/refresh").body([Vec::<u8>::new()]);
                to has_no_refresh_route {
                    have(status) equal(404),
                    have(body) equal(String::new())
                }
            }
        }
        when its_admission_is_bounded {
            let mode = Mode::Bounded;
            to serves_the_public_page {
                have(status) equal(200),
                have(&body) contain("Public ISR page"),
                have(&body) contain("Revision 0,"),
                have(isr_values) equal(vec!["revision-0".to_owned(), "public".to_owned()])
            }
            when a_refresh_is_posted {
                let call = Call::post("/refresh").body([Vec::<u8>::new()]);
                to accepts_the_refresh {
                    have(status) equal(202),
                    have(body) equal("Refresh requested".to_owned())
                }
            }
        }
    }
}

/// A call of the server function of `auth_extractor` with the session
/// cookie `session`, when there is one.
#[cfg(feature = "cookie")]
fn current_user_name(session: Option<&str>) -> Call {
    let call = Call::post("/api/current_user_name")
        .header("content-type", "application/x-www-form-urlencoded")
        .body([Vec::<u8>::new()]);
    match session {
        Some(session) => call.header("cookie", format!("session={session}")),
        None => call,
    }
}

#[cfg(feature = "cookie")]
lets_expect! {
    expect(answer(Example::AuthExtractor, &call)) as the_auth_extractor_example {
        let session = Some("demo-session");
        let call = current_user_name(session);
        to answers_the_name_of_the_user_of_the_session {
            have(status) equal(200),
            have(body) equal("\"Ada\"".to_owned())
        }
        when the_request_has_no_session_cookie {
            let session = None;
            to answers_the_error_of_the_missing_cookie {
                have(status) equal(500),
                have(body) equal("ServerError|error running server function: missing session cookie".to_owned())
            }
        }
        when the_session_is_unknown {
            let session = Some("other");
            to answers_the_error_of_the_unknown_session {
                have(status) equal(500),
                have(body) equal("ServerError|error running server function: unknown session".to_owned())
            }
        }
    }
}
