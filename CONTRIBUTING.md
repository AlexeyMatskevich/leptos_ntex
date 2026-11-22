# Contributing

This crate is an unofficial ntex adapter for Leptos. Keep the public Leptos integration contract compatible. Check behavior against
the resolved Leptos and ntex versions before borrowing upstream implementation.

## Local Checks

Run these before opening a PR:

```sh
cargo test --locked
cargo test --locked --all-features
cargo clippy --locked --all-targets --all-features -- -D warnings
CLIPPY_CONF_DIR=ci/clippy-production cargo clippy --locked --lib --all-features -- -D warnings
CLIPPY_CONF_DIR=ci/clippy-production cargo clippy --locked --lib --no-default-features -- -D warnings
CLIPPY_CONF_DIR=ci/clippy-library-tests cargo clippy --locked --lib --profile test --all-features -- -D warnings
CLIPPY_CONF_DIR=ci/clippy-integration-tests cargo clippy --locked --test '*' --all-features --features ntex/tokio -- -D warnings
CLIPPY_CONF_DIR=ci/clippy-integration-tests cargo clippy --locked --test '*' --no-default-features --features ntex/tokio -- -D warnings
cp Cargo.lock ci/consumer/Cargo.lock
cargo clippy --manifest-path ci/consumer/Cargo.toml --all-targets -- -D warnings
RUSTDOCFLAGS="-D warnings" cargo doc --locked --all-features --no-deps
RUSTDOCFLAGS="-D warnings" cargo doc --locked --all-features --no-deps --document-private-items
scripts/red --self-test
scripts/red --changed master
```

`scripts/red` needs Python 3.11 or later.

`cargo fmt --all -- --check` and
`cargo fmt --manifest-path ci/consumer/Cargo.toml -- --check` are also expected
to pass. If you run `cargo fmt`, check the diff and keep format-only churn
separate from behavior changes when practical.

## Development Notes

- `examples/basic.rs` is the smoke-test app for manual SSR checks:
  `cargo run --example basic`.
- Prefer `register_leptos_routes` inside `App::configure` for examples and
  docs, and `leptos_routes_service` after the first service of an `App` and
  in a scope.
- Keep MIME detection and file streaming delegated to `ntex-files`; the
  evaluation of conditional and range requests and the validators of a file
  belong to `src/representation.rs`.
  Integration workarounds must name the affected dependency version and carry
  a regression test for the observable HTTP contract. Remove them only when
  that test passes with the corrected dependency.
- In the text that `tests/source_claims.rs` walks, it compares with
  `Cargo.lock` a version written after the name of a crate of `Cargo.lock` or
  of its list `CRATES`, in the forms that `mentions` there reads, so a change
  of `Cargo.lock` also revises each sentence whose version it no longer
  holds. Write the version of another release, such as a past one or a
  bound, as a requirement, `ntex =3.12.3` or `ntex-rt >=4.9`, which is not
  compared. A crate whose version is compared is declared in `CRATES`.
- Server-function payload limits and WebSocket knobs belong in
  `LeptosServerFnConfig`, registered as a value of the `WebAppConfig` of the
  application, as its rustdoc says.
- Before changing a requirement in `Cargo.toml`, read the comment above it, if
  it has one, and the module documentation of `tests/dependency_requirements.rs`,
  `tests/dependency_floors.rs` and `tests/locked_packages.rs`.
- When the Upstream workflow fails, act on the message of the report in
  `tests/newer_releases.rs`. For a release that has no entry in
  `ci/reviewed-releases.txt`, either raise the requirement in `Cargo.toml` or
  review the release and add an entry with the outcome of the review. Remove
  or revise an entry that the report rejects. `reviews_of` in that file
  describes an entry and its outcome.
- A change that raises the requirement on a crate in the report's table, or
  removes that crate from `Cargo.toml`, removes or revises in the same change
  each entry for the crate that then covers no release the report lists, and
  runs the report with the command in the module documentation of
  `tests/newer_releases.rs`.
- When an advisory or a yanked release fails the `supply-chain` job, update the
  package in `Cargo.lock` within the requirements in `Cargo.toml`; for an
  advisory that no such release fixes, add its ID to `ignore` in
  `.cargo/audit.toml` with a comment that gives the reason, a review date and
  when to remove it. Add a license to `allow` in `deny.toml` only after reading
  its terms. cargo-deny 0.20.2 drops the dependency edges under `cfg(any())`,
  so it checks no license or source of a package that only the `cfg(any())`
  tables of `Cargo.toml` reach, such as tokio and mio; `cargo audit` reads
  every package of `Cargo.lock`.
- A `static` that you add to, move in or remove from the production code of
  `src/`, including one in a `thread_local!` call, also changes its row of
  `PROCESS_WIDE` in `tests/platform_conditionals.rs`, which gives how the
  specifications keep the leaves of one test binary apart at it.
- Code under `#[cfg(test)]` or another `cfg` of test builds that you add to
  or remove from the production code of `src/`, outside the body of a test
  module, also changes its row of `TEST_ONLY` in
  `tests/platform_conditionals/test_only.rs`, unless the code is a module,
  an import or a statement that is only a call of `crate::checkpoint`. No
  row names a `cfg!(test)` call, a `cfg_attr(test, ..)` or a
  `#![cfg(test)]`; give the reason for one in review.
- Keep public docs compiling with `RUSTDOCFLAGS="-D warnings"`; this crate uses
  the README as crate-level docs.

## Optional MCP development tools

The wrappers in `scripts/` launch preinstalled executables. They never install
packages at startup. Review and install a specific tool version separately,
then set `CONTEXT7_MCP_BIN` and `GITHUB_MCP_BIN` to its executable path before
starting the editor. The commands must support stdio and the corresponding
environment variable (`CONTEXT7_API_KEY` / `GITHUB_PERSONAL_ACCESS_TOKEN`).
Credentials continue to come from `rbw`.

The Context7 wrapper has the same name as the npm executable, so use an
absolute `CONTEXT7_MCP_BIN` path when `scripts/` comes first in `PATH`.
The previous `@modelcontextprotocol/server-github` package is archived; choose
and maintain the installed GitHub server explicitly. These optional tools are
not dependencies of the Rust library or its release checks.

## Test specifications

Build unit and request/API specifications from observable behavior:

1. List the characteristics that affect the behavior, their distinct states and
   a default state for each characteristic.
2. Identify dependencies between characteristics. Prune impossible combinations
   and combinations with equivalent behavior, and explain each omission.
3. Arrange the remaining cases in a context tree. Put defaults at the root and
   override states in nested contexts; trace each leaf to its expected behavior.
4. Write the specification and run the selected tests. Then record what makes
   it fail: add an entry under `red/` that names small edits of the code and
   the `lets_expect` leaves that must fail under them. For a fix, the edits
   narrow the fixed rule back to the single case that was reported; for a new
   rule, they remove the rule. Run `scripts/red` with the name of the entry. It
   applies the edits to a copy of the tracked files, so add a new file to the
   index first. An entry counts when the run reports it `Red`; the docstring of
   `scripts/red` shows the form of an entry, and its `classify` names the
   states of a run; an entry holds the leaves of its `spec` only (`Misfiled`).
   Entries run their leaves with `--all-features`; an edit of code under
   `cfg(not(feature = …))` is outside what an entry records.

A synchronous `lets_expect` subject can run an ntex runtime fixture; do not
switch the application runtime to satisfy a test macro. A test takes a
directory in the system temporary directory from `support::root::TempRoot` in
`tests/support/root.rs`. Keep other required cleanup under RAII, because
`after` does not execute after a panic.

Keep investigation notes and command logs outside product documentation. In
PRs, report the exact test commands and results, including filters that select
zero tests and any checks that did not finish. A listing, compilation, timeout
or successful stress run is not evidence that a particular regression was
exercised.

## Replacing a construction

The leaves and the `red/` entries of the code being replaced are the list of
what it guaranteed. Move each of them to the new code, or remove it and say in
the commit message which guarantee is dropped.

- When the new code needs a different fixture and the old code still works
  under it, change the fixture first, in a commit of its own, with the leaves
  green.
- When the old fixture cannot build against the new code, remove the leaf and
  write a new one under a new name in the replacing commit. In the replacing
  commit, a leaf that keeps its name keeps its fixture.
- A commit that changes production code and rewrites existing lines of a
  specification says why in its message.

## Release Checklist

1. Update `CHANGELOG.md` for the actual public changes and known limitations.
2. Run the local checks above on the MSRV, Rust 1.97, that `rust-version` in
   `Cargo.toml` declares, and on current stable.
3. Execute every combination of `cookie`, `tracing` and `islands-router`, including
   no features. CI executes each combination with each value of the `runtime`
   axis of the job `test` in `.github/workflows/rust.yml`, on Linux. Its value
   `""` leaves the reactor to ntex, which on Linux takes io-uring and falls back
   to polling when it cannot construct io-uring; the leg of that value without
   features prints the lines in which ntex logs the reactors it constructs.
   With `ntex/neon-uring` as the only runtime feature, ntex does not build for
   a Unix target other than Linux, such as macOS, and a System panics where it
   cannot construct io-uring. Test the same runtime axis locally; `--all-features`
   alone enables only this adapter's features. Verify other intended platforms
   and runtimes separately and record any gaps.
4. Build and run a separate consumer, such as `ci/consumer`, without this
   repository's dev-dependencies.
   Check both the release lockfile and a fresh dependency resolution; dev feature
   unification must not hide missing runtime dependencies.
5. Run `cargo audit` with a current RustSec database. Record its revision/date and
   review informational soundness and maintenance advisories as well as reported
   vulnerabilities. Inspect new dependency licenses and sources.
6. Confirm README examples and all `examples/` targets compile. Check hydration
   and client navigation in a browser when their integration changes.
7. Verify rustdoc with the two `cargo doc` commands above.
8. Inspect `cargo package --locked --list`, then run `cargo package --locked` to
   verify the archive without publishing. Review included files and public API
   compatibility against the previous release.
9. Re-run relevant cancellation, concurrent publication and real TCP regressions
   after dependency updates. Compare performance under the same bounded workload
   when changing rendering, storage or connection buffering.
10. Run `scripts/red --all` on Linux.
