//! Helpers that a test target includes: a target under `tests/` with
//! `mod support;`, and the unit tests of the library from `src/tests.rs`.
//! The module that includes it names the adapter crate `adapter`.

#![allow(
    dead_code,
    reason = "a test target that includes this module may use only a part of it"
)]

use super::adapter;

pub mod blocking;
pub mod characters;
pub mod collection;
#[cfg(unix)]
pub mod fifo;
pub mod gate;
pub mod h2;
pub mod http;
#[cfg(unix)]
pub mod mode;
pub mod modules;
pub mod ntex_family;
pub mod panics;
pub mod process;
pub mod root;
pub mod runtime;
pub mod server_fns;
#[cfg(unix)]
pub mod socket;
pub mod surface;
#[cfg(unix)]
pub mod taken;
pub mod thread_end;
pub mod wire;
pub mod ws;
