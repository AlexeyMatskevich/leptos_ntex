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
CLIPPY_CONF_DIR=ci/clippy-library-tests cargo clippy --locked --lib --profile test --no-default-features -- -D warnings
CLIPPY_CONF_DIR=ci/clippy-integration-tests cargo clippy --locked --test '*' --all-features --features ntex/tokio -- -D warnings
CLIPPY_CONF_DIR=ci/clippy-integration-tests cargo clippy --locked --test '*' --no-default-features --features ntex/tokio -- -D warnings
RUSTFLAGS="--cfg leptos_ntex_case_folding_directory" CLIPPY_CONF_DIR=ci/clippy-library-tests cargo clippy --locked --lib --profile test --all-features -- -D warnings
RUSTFLAGS="--cfg leptos_ntex_case_folding_directory" CLIPPY_CONF_DIR=ci/clippy-library-tests cargo clippy --locked --lib --profile test --no-default-features -- -D warnings
RUSTFLAGS="--cfg leptos_ntex_case_folding_directory" CLIPPY_CONF_DIR=ci/clippy-integration-tests cargo clippy --locked --test '*' --all-features --features ntex/tokio -- -D warnings
RUSTFLAGS="--cfg leptos_ntex_case_folding_directory" CLIPPY_CONF_DIR=ci/clippy-integration-tests cargo clippy --locked --test '*' --no-default-features --features ntex/tokio -- -D warnings
cp Cargo.lock ci/consumer/Cargo.lock
cargo clippy --manifest-path ci/consumer/Cargo.toml --all-targets -- -D warnings
RUSTDOCFLAGS="-D warnings" cargo doc --locked --all-features --no-deps
RUSTDOCFLAGS="-D warnings" cargo doc --locked --all-features --no-deps --document-private-items
scripts/red --self-test
scripts/red --changed master
```

`scripts/red` needs Python 3.11 or later. No CI job runs it: the author of a
change runs the self-test and the entries that the change touches.

The two `cargo test` commands above depend on the machine that runs them. The
`test` job of `.github/workflows/rust.yml` runs the suite on Linux, on a
machine of which each of these holds:

- The user is not root. Leaves take the permission to read, to write or to
  search from a file or a directory of a fixture and expect the refusal,
  which root does not get. A fixture sets permission bits with
  `tests/support/mode.rs`, which fails the leaf with this condition when the
  process can still read or write an entry, or search a directory, whose
  mode takes that permission from the owner.
- `mkfifo`, `sh`, `true`, `bash` and `git` are programs in `PATH`.
- The working tree is a git checkout: `tests/source_claims.rs` reads the
  files that git tracks.
- The system temporary directory, which `TMPDIR` names when it is set, has a
  path that is UTF-8 and short enough for the path of a socket that a
  fixture binds under it to fit in a socket address, on a file system that
  keeps the permission bits of Unix, symbolic links, FIFOs, sockets and, on
  Linux, a name that is not UTF-8. It matches a name byte for byte: neither
  the case of a letter nor Unicode normalization makes two names one, and a
  leaf that takes a root there with `TempRoot::with_name_rule` fails with
  this condition otherwise.
- A port of `127.0.0.1` can be bound.

`cargo fmt --all -- --check` and
`cargo fmt --manifest-path ci/consumer/Cargo.toml -- --check` are also expected
to pass. If you run `cargo fmt`, check the diff and keep format-only churn
separate from behavior changes when practical.

## Development Notes

- `tests/examples.rs` runs each example from the `serve` function that its
  `main` calls, in a child process, and reads its answers over TCP; it runs
  neither the `main` of an example, which binds port 3000, nor the page of
  `isr_startup` after a refresh. For manual checks in a browser:
  `cargo run --example basic`.
- Prefer `register_leptos_routes` inside `App::configure` for examples and
  docs, and `leptos_routes_service` after the first service of an `App` and
  in a scope.
- Keep MIME detection and file streaming delegated to `ntex-files`; the
  evaluation of conditional and range requests and the validators of a file
  belong to `src/representation.rs`.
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
- `--all-features` alone enables only this adapter's features, not a runtime
  feature of ntex. With `ntex/neon-uring` as the only runtime feature, ntex
  does not build for a Unix target other than Linux, such as macOS, and a
  System panics where it cannot construct io-uring.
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

## Statements about behaviour

A fact about the behaviour of this crate is written in one place. A text that
needs the fact elsewhere names that place and does not repeat it. For the
kinds of statement below, the place is:

| Statement | Where it is written |
|---|---|
| What one public item returns, when it returns an error and when it panics | The rustdoc of the item, with the errors under `# Errors` and the panics under `# Panics` |
| What an operator of an application observes and no single public item answers for, such as the files of a deployment or the order of a start | The page of the topic under `src/guide/`, a module whose documentation is the page; `README.md` keeps what a first deployment needs and refers to the page |
| A difference from `leptos_actix` or `leptos_axum`, and its reason | `ACTIX_TO_NTEX_NOTES.md`, for the releases of them that its first paragraph names |
| Why the code is built as it is | A comment at the code |
| A defect of a dependency that the code works around | A comment at the workaround, which names the crate and the version that has the defect |
| A change since the last release | `CHANGELOG.md`, under `[Unreleased]` |
| What a leaf of a specification pins | The name of the leaf and of the contexts above it |

A status or a limit that one public item produces is the behaviour of that
item: its rustdoc states it, and the README and the pages under `src/guide/`
refer to that rustdoc.

A platform, a runtime of ntex, a toolchain or a feature that `README.md`
calls supported has a job of a workflow under `.github/workflows/` that runs
the tests with it, and the README does not call a value without such a job
supported. A change that makes the README name such a value adds the job, or
the value to the matrix of a job, in the same change.

Comments and rustdoc:

- A comment says why the code is as it is. It does not list the callers of the
  code and does not retell an earlier version of it.
- Write a statement about another crate after reading the release that the
  statement names.
- In a doc comment, name an item with an intra-doc link,
  ``[`Request::with`]``, not with a code span alone, when rustdoc takes a
  link to that item there without a warning.
- Integration workarounds must name the affected dependency version and carry
  a regression test for the observable HTTP contract. Remove them only when
  that test passes with the corrected dependency.
- Keep the two `cargo doc` commands of "Local Checks" passing; they read the
  README too, which is the crate-level documentation.

`tests/source_claims.rs` reads some of these statements in the text of the
repository. Its rules are written in that file, in its module documentation
and in the rustdoc of its items; the rustdoc of `unconfirmed_versions` there
gives how to write the version of a release other than the one in
`Cargo.lock`, such as a past one or a bound, and the rustdoc of `CRATES`
which crates it is written for.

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

A specification describes the behavior of one subject for one consumer under
one responsibility. Work it out before the code of the test:

1. Name the subject, the consumer whose need explains it, the work the
   subject answers for to that consumer, and what the consumer observes of
   it. When that work needs "and" to be named, no consumer can be named but
   "the caller", the preparation is heavy, or the check needs a private field
   or a count of calls, the defect is in the design of the code: restructure
   the code, in the same change or in one of its own, rather than write the
   heavy specification.
2. List the characteristics that affect the behavior, their distinct states and
   a default state for each characteristic.
3. Identify dependencies between characteristics. Prune impossible combinations
   and combinations with equivalent behavior, and explain each omission.
   Write independent characteristics as nested levels in one order and do not
   write out their product: every pair of states meets in at least one leaf,
   so four characteristics of three states take about nine leaves, not
   eighty-one. Whoever claims that characteristics are independent gives the
   argument in a comment at those levels; characteristics that share state or
   a branch of the behavior are crossed in full.
4. Move a group of related characteristics that answers for a work of its own
   into a subject of its own, with its own specification. It leaves one
   characteristic in the specification of its caller, such as "did the payment
   go through?", with the states that the caller tells apart.
5. Arrange the remaining cases in a context tree. Put defaults at the root and
   override states in nested contexts; trace each leaf to its expected behavior.
6. Write each expectation in its leaf as a value from the domain: the rustdoc,
   the README, an RFC, the official Leptos adapters. An expectation is not
   computed by a helper from the parameters of the case and not copied from
   what the code returns.
7. Write the specification and run the selected tests. Then record what makes
   it fail: add an entry under `red/` that names small edits of the code and
   the `lets_expect` leaves that must fail under them. For a fix, the edits
   narrow the fixed rule back to the single case that was reported; for a new
   rule, they remove the rule. Run `scripts/red` with the name of the entry. It
   applies the edits to a copy of the tracked files, so add a new file to the
   index first. An entry counts when the run reports it `Red`; the docstring of
   `scripts/red` shows the form of an entry, and its `classify` names the
   states of a run; an entry holds the leaves of its `spec` only (`Misfiled`).
   A leaf that fails because a step of the test support reached its deadline
   makes the entry `Panicked`, which is not evidence. When the defect shows as
   an answer that never comes, the step that reads the answer returns a
   `Result` and the leaf expects `Ok`, so the leaf fails by its assertion.
   Entries run their leaves with `--all-features`; an edit of code under
   `cfg(not(feature = …))` is outside what an entry records.

The shared stands are modules of `tests/support/`; the documentation of a
stand states what it delivers and what it refuses. Choose the stand by the
property under test. `call` of `tests/support/http.rs` delivers a
request to a service in process and returns the response as data; a request
has no version and no framing there. A spec that observes a header field
reads it with the readers of that module, which give every line of the
field, each read from its bytes. A property of the bytes of HTTP/1, such as
the version, the framing, a target that does not parse, the order of the
header names or the end of a connection, takes a peer of
`tests/support/wire.rs`: `MemoryPeer` without a port or a kernel, `TcpPeer`
when the property is how a real connection ends. A leaf starts a server of
`ntex::web::test` with `server` of that module. `tests/support/h2.rs` is the
peer of HTTP/2 and `tests/support/ws.rs` reads WebSocket frames over the peers
of HTTP/1. `tests/support/blocking.rs` bounds blocking work, gives its
answer as a `Result` with `answered`, and observes an attempt made while
holders are alive; `tests/support/fifo.rs` makes each FIFO of a fixture with
the mode that the fixture names, `tests/support/mode.rs` sets the permission
bits of each entry of a fixture, and `tests/support/socket.rs` each socket
of a fixture; and `tests/support/process.rs` gives a case a fresh process,
as a report, as a `Result` with `answered`, as its end or as a child that
the leaf holds; it is the one way a test binary starts itself again.

A leaf runs a future on an ntex System through a run of
`tests/support/runtime.rs`; do not switch the application runtime to satisfy
a test macro. The documentation of that module states how a run and a named
step of a scenario are bounded and how the deadline is set.

A leaf does not read the clock and does not wait for a duration. It waits for
an event, and it gives the code a moment as a value. Threads and tasks of a
scenario meet at an event, for which `tests/support/gate.rs` has a gate. The
lints of `ci/clippy-library-tests` and `ci/clippy-integration-tests` refuse
the calls that a specification does not make, and the reason of each entry
names what it uses instead, for a wait the bound; a place that needs a
refused call allows it and names why. A positive expectation of what a
timer, another thread or the operating system brings waits for its event,
not for a number of yields. The documentation of `settle` in
`tests/support/runtime.rs` states which observation it serves, why the
number of its turns is no span of time, and where a leaf does not call it.
Whether a wake is delivered is observed as a value, with a waker that counts
its wakes.

A test takes a directory in the system temporary directory from
`support::root::TempRoot` in `tests/support/root.rs`. A leaf that needs a
current directory of its own, as a relative `site_root` does, plays in a
child process of `tests/support/process.rs` and makes a `TempRoot` the
current directory of that child; the lints of `ci/clippy-library-tests` and
`ci/clippy-integration-tests` refuse `std::env::set_current_dir`, which the
fixture of such a child allows. A leaf whose value depends on the
descriptors of its process, as a lock that only the close of its file ends
does, plays in such a child too, because another leaf of the binary may
start a process meanwhile. Keep other required cleanup under RAII,
because `after` does not execute after a panic. The
`test` job of `.github/workflows/rust.yml` runs the suite with an empty
directory as `TMPDIR` and fails when the suite leaves an entry in it; to make
that check of a run of yours, set `TMPDIR` to a new empty directory and list
it after the run.

The specifications of a directory that folds case, in the modules
`in_a_directory_that_folds_case`, compile with
`--cfg leptos_ntex_case_folding_directory` and take their roots in the
directory that `LEPTOS_NTEX_CASE_FOLDING_DIRECTORY` names, which must match
names regardless of the case of a letter and of Unicode normalization. The
`case-folding` job of `.github/workflows/rust.yml` makes such a directory on
a tmpfs and runs them:

```sh
RUSTFLAGS="--cfg leptos_ntex_case_folding_directory" \
LEPTOS_NTEX_CASE_FOLDING_DIRECTORY=/path/to/directory \
cargo test --locked --all-features --lib --test static_work_identity in_a_directory_that_folds_case
```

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

1. Update `CHANGELOG.md` for the public changes since the last release.
2. Check that every job of `.github/workflows/rust.yml` passed in the run for
   the commit that you release.
3. Check that the latest run on the `schedule` trigger of each workflow under
   `.github/workflows/` that has one passed and started less than 24 hours
   before you publish.
4. Review the license and the source of each package that `Cargo.lock` gained
   since the last release and that only the `cfg(any())` tables of
   `Cargo.toml` reach.
5. Check hydration and client navigation in a browser when their integration
   changes.
6. Review the files that `cargo package --locked --list` prints. Step
   `Compare the public API with a release on crates.io` of job `quality`
   fails when cargo-semver-checks finds a breaking change of the public API
   that the version in `Cargo.toml` does not admit.
7. Compare performance under the same bounded workload when changing
   rendering, storage or connection buffering.
8. Run `scripts/red --self-test`.
9. Run `scripts/red --changed TAG` on Linux, where `TAG` is the tag of the
   previous release.
