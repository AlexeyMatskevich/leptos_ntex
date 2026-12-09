//! Dependencies in the public API: the reference for an operator.
//!
//! Of the crates that the `[dependencies]` table of the manifest of this crate
//! names, these define or re-export an item that the public API of this crate
//! holds in a signature, in a public field or as a trait that a public type
//! implements: `any_spawner`, `bytes`, `futures`, `http`, `leptos`,
//! `leptos_integration_utils`, `leptos_router`, `ntex` and `server_fn`. The API
//! names some of these items by a path of another crate: `ntex::http::StatusCode`
//! is a type of `http`, and `ntex` re-exports items of the other ntex crates. A
//! release of this crate that moves its requirement on one of the listed crates,
//! or on an ntex crate whose items the API names under `ntex`, to a new major
//! release of that crate, or to a new minor release while its major number is 0,
//! is a breaking release of this crate, and the
//! [changelog](https://github.com/AlexeyMatskevich/leptos_ntex/blob/master/CHANGELOG.md)
//! names the new release line under `Breaking`. For the release lines of the ntex
//! crates that the manifest requires, see the section "Quick start" of
//! [the crate documentation](crate).
