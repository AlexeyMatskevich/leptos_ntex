//! Isolated, own-process check of the executor clean-start branch — the lazy
//! `ensure_executor_initialized()` reached through `generate_route_list`.
//!
//! Each `.rs` file directly under `tests/` is a SEPARATE test binary, so this
//! process is guaranteed to start with no executor installed on
//! `any_spawner`, by this crate or by anyone else.
//!
//! The leaf observes the lazy installer directly, in a process where
//! `generate_route_list` is the first thing that touches the executor.

use leptos::prelude::*;
use leptos_meta::provide_meta_context;

#[component]
fn CleanStartProbeApp() -> impl IntoView {
    provide_meta_context();
    view! { <h1>"clean-start probe"</h1> }
}

fn clean_start_outcomes() -> (bool, bool, bool) {
    let _routes = leptos_ntex_unofficial::generate_route_list(CleanStartProbeApp);
    (
        any_spawner::Executor::init_custom_executor(leptos_ntex_unofficial::NtexExecutor).is_err(),
        leptos_ntex_unofficial::try_init_executor().is_ok(),
        leptos_ntex_unofficial::try_init_executor().is_ok(),
    )
}

lets_expect::lets_expect! {
    expect(clean_start_outcomes()) as lazy_executor_installation_in_a_fresh_process {
        to installs_and_remains_idempotent { equal((true, true, true)) }
    }
}
