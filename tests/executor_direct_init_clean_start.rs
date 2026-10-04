//! Isolated, own-process check of `try_init_executor()` as the literal FIRST
//! executor-touching call in a fresh process.
//!
//! `try_init_executor()`'s own doc comment documents this exact usage: "Call
//! this explicitly when the app mixes multiple runtimes... and you want to
//! fail fast at startup." Only a genuinely fresh process, with
//! `try_init_executor()` itself as the very first caller, exercises this
//! specific documented contract: that a direct `try_init_executor()` call,
//! first, in a clean process, actually performs the install and reports `Ok`,
//! not some stale/cached result.
//!
//! Each `.rs` file directly under `tests/` is a separate test binary/process,
//! so this process starts with no executor installed on `any_spawner`.

lets_expect::lets_expect! {
    expect((
        leptos_ntex_unofficial::try_init_executor().is_ok(),
        leptos_ntex_unofficial::try_init_executor().is_ok(),
        any_spawner::Executor::init_custom_executor(leptos_ntex_unofficial::NtexExecutor).is_err(),
    )) as explicit_executor_installation_in_a_fresh_process {
        to installs_and_remains_idempotent { equal((true, true, true)) }
    }
}
