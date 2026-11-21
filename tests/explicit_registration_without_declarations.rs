//! What `register_explicit` does in a process that declares no server
//! function, as on a platform where `inventory` does not work: the function
//! is the one that `server_fn_paths` lists, and serves its path and method.
//!
//! The functions that the `#[server]` macro declares are the ones linked into
//! the binary, so this state takes a binary of its own, which declares none;
//! its one case runs in a fresh child process with the role [`process_role`].

mod support;

use leptos_ntex_unofficial as adapter;

use adapter::register_explicit;
use leptos::prelude::*;
use lets_expect::*;
use server_fn::ServerFn;
use support::{process, server_fns::served};

/// A function of `POST` that implements `ServerFn` by hand.
#[derive(Clone, server_fn::serde::Serialize, server_fn::serde::Deserialize)]
#[serde(crate = "server_fn::serde")]
struct Alone {}

impl ServerFn for Alone {
    const PATH: &'static str = "/registration/alone";
    type Client = server_fn::client::browser::BrowserClient;
    type Server = adapter::NtexServerFnBackend;
    type Protocol = server_fn::Http<server_fn::codec::PostUrl, server_fn::codec::Json>;
    type Output = String;
    type Error = ServerFnError;
    type InputStreamError = ServerFnError;
    type OutputStreamError = ServerFnError;

    async fn run_body(self) -> Result<String, ServerFnError> {
        Ok("alone".into())
    }
}

/// Registers [`Alone`] as the first use of the registry and reports the
/// listing of [`served`].
fn scenario(case: &str) {
    match case {
        "the first use of the registry" => register_explicit::<Alone>(),
        _ => panic!("this spec has no case named {case}"),
    }
    process::observed(served("/registration/{tail}*"));
}

/// The role of a child process.
#[test]
fn process_role() {
    process::play(scenario);
}

lets_expect! {
    expect(process::fresh("process_role", case)) as a_function_registered_explicitly_in_a_process_without_declarations {
        let case = "the first use of the registry";

        to is_the_one_listed_and_served {
            have(observation) equal(format!("{:?}", [("/registration/alone", "POST", 200, "\"alone\"")]))
        }
    }
}
