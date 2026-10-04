//! Two probes of crate releases that came out after the versions in
//! `Cargo.lock`, and the specs of how each probe reads what Cargo did.
//!
//! The probes are ignored by default: they resolve dependencies from
//! crates.io, and the first one may also check and test a copy of this package
//! ([`probe_release_lines`]). Run them with
//! `cargo test --locked --test upstream_releases -- --ignored --nocapture --test-threads=1`.
//! A probe fails when it found something to act on or could not run;
//! [`probe_release_lines`] says which failed test runs it cannot tell apart.
//!
//! Cargo reads and edits the manifests, the `toml` crate reads lockfiles,
//! the `semver` crate reads versions and requirements, and `serde_json` reads
//! the output of `cargo metadata` and of the builds.

use lets_expect::*;
use semver::{Comparator, Op, Version, VersionReq};
use serde::Deserialize;
use std::{
    cell::Cell,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

/// The part of the output of `cargo metadata --format-version 1` read here.
#[derive(Deserialize)]
struct Metadata {
    packages: Vec<Package>,
}

#[derive(Deserialize)]
struct Package {
    dependencies: Vec<Dependency>,
}

#[derive(Deserialize, Clone, Debug, PartialEq)]
struct Dependency {
    name: String,
    req: String,
    kind: Option<String>,
    rename: Option<String>,
    optional: bool,
    uses_default_features: bool,
    features: Vec<String>,
    target: Option<String>,
}

/// The part of a lockfile read here.
#[derive(Deserialize)]
struct Lockfile {
    package: Vec<Locked>,
}

#[derive(Deserialize, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Locked {
    name: String,
    version: String,
}

/// The manifest's `cfg(any())` target table; the comment above it in
/// `Cargo.toml` says what it is for.
const HOLDING_TABLE: &str = "cfg(any())";

/// The dependencies the release-line probe relaxes: every dependency of the
/// [`HOLDING_TABLE`] and every other one whose requirement is a single `~` or
/// `=` comparator.
///
/// The probe is written for relaxed dependencies that are normal, not
/// optional, not renamed, and required with a single `~` comparator. For any
/// other relaxed dependency it returns the one line
/// `the probe is written for normal, non-optional, unrenamed dependencies
/// required with one ~ comparator; revise it for <name> = "<req>"`.
///
/// The probe then removes the entries of the [`HOLDING_TABLE`] and runs
/// `cargo add` with `^` in place of each other `~`; [`widened`] says what it
/// requires of the manifest that this writes.
fn relaxed(dependencies: &[Dependency]) -> Result<Vec<Dependency>, String> {
    let relaxed: Vec<Dependency> = dependencies
        .iter()
        .filter(|dependency| {
            dependency.target.as_deref() == Some(HOLDING_TABLE)
                || matches!(
                    single_comparator(&dependency.req).map(|comparator| comparator.op),
                    Some(Op::Tilde | Op::Exact)
                )
        })
        .cloned()
        .collect();
    for dependency in &relaxed {
        if dependency.kind.is_some()
            || dependency.optional
            || dependency.rename.is_some()
            || tilde(&dependency.req).is_none()
        {
            return Err(format!(
                "the probe is written for normal, non-optional, unrenamed dependencies \
                 required with one ~ comparator; revise it for {} = \"{}\"",
                dependency.name, dependency.req
            ));
        }
    }
    Ok(relaxed)
}

/// The comparator of `requirement` when it is a single comparator.
fn single_comparator(requirement: &str) -> Option<Comparator> {
    let requirement = VersionReq::parse(requirement).ok()?;
    match requirement.comparators.as_slice() {
        [comparator] => Some(comparator.clone()),
        _ => None,
    }
}

/// The comparator of `requirement` when it is a single `~` comparator.
fn tilde(requirement: &str) -> Option<Comparator> {
    single_comparator(requirement).filter(|comparator| comparator.op == Op::Tilde)
}

/// Checks that `manifest`, the dependencies of the manifest after the probe
/// relaxed it, admits the next minor line of each of the `relaxed`
/// dependencies.
///
/// For a relaxed dependency required with `R`, the next minor line starts at
/// `R`'s major, its minor plus one (one when `R` names no minor) and patch 0.
/// The probe is written for requirements `R` that exclude that version; for
/// one that admits it, such as `~1`, it returns the one line
/// `the probe is written for ~ requirements that exclude the next minor line;
/// revise it for <name> = "<req>", which admits <version>`. Every entry of
/// that name in `manifest`, of any kind and in any table, has to admit the
/// version; for the first entry that does not, it returns
/// `the relaxed manifest does not admit <name> <version>: <entry>; revise
/// the probe`. Which versions a requirement admits is what `semver` says.
fn widened(relaxed: &[Dependency], manifest: &[Dependency]) -> Result<(), String> {
    for dependency in relaxed {
        let comparator = tilde(&dependency.req).expect("a relaxed requirement is ~");
        let next = Version::new(comparator.major, comparator.minor.unwrap_or(0) + 1, 0);
        let requirement = VersionReq::parse(&dependency.req).expect("a relaxed requirement parses");
        if requirement.matches(&next) {
            return Err(format!(
                "the probe is written for ~ requirements that exclude the next minor line; \
                 revise it for {} = \"{}\", which admits {next}",
                dependency.name, dependency.req
            ));
        }
        for entry in manifest
            .iter()
            .filter(|entry| entry.name == dependency.name)
        {
            let admitted = VersionReq::parse(&entry.req)
                .expect("cargo metadata prints requirements that parse")
                .matches(&next);
            if !admitted {
                return Err(format!(
                    "the relaxed manifest does not admit {} {next}: {}; revise the probe",
                    dependency.name,
                    entry_in_manifest(entry)
                ));
            }
        }
    }
    Ok(())
}

/// `entry` as `<name> = "<req>"`, followed by its kind and target in
/// parentheses when it has them.
fn entry_in_manifest(entry: &Dependency) -> String {
    let place: Vec<String> = [("kind", &entry.kind), ("target", &entry.target)]
        .into_iter()
        .filter_map(|(field, value)| value.as_ref().map(|value| format!("{field} {value}")))
        .collect();
    let written = format!("{} = \"{}\"", entry.name, entry.req);
    if place.is_empty() {
        written
    } else {
        format!("{written} ({})", place.join(", "))
    }
}

/// `comparator` with `op` in place of its own operator.
fn with_op(comparator: &Comparator, op: Op) -> String {
    Comparator {
        op,
        ..comparator.clone()
    }
    .to_string()
}

/// A relaxed dependency and the version Cargo resolved for it, if any.
struct Line {
    dependency: Dependency,
    resolved: Option<Version>,
}

impl Line {
    /// How the resolved version leaves the requirement, when it does.
    fn moved(&self) -> Option<String> {
        let Dependency { name, req, .. } = &self.dependency;
        match &self.resolved {
            None => Some(format!("{name} not resolved (requirement {req})")),
            Some(version) => {
                let requirement = VersionReq::parse(req).expect("a relaxed requirement parses");
                (!requirement.matches(version))
                    .then(|| format!("{name} {version} (requirement {req})"))
            }
        }
    }
}

/// Each relaxed dependency with the version of that name in `resolved`. A
/// name with two or more versions in `resolved` is outside what the probe
/// raises, one release line per crate, and gives the one line that says so.
fn lines(relaxed: &[Dependency], resolved: &[Locked]) -> Result<Vec<Line>, String> {
    relaxed
        .iter()
        .map(|dependency| {
            let versions: Vec<&Locked> = resolved
                .iter()
                .filter(|locked| locked.name == dependency.name)
                .collect();
            let resolved = match versions.as_slice() {
                [] => None,
                [locked] => Some(
                    Version::parse(&locked.version).expect("a lockfile records semver versions"),
                ),
                _ => {
                    let versions: Vec<&str> = versions
                        .iter()
                        .map(|locked| locked.version.as_str())
                        .collect();
                    return Err(format!(
                        "the probe raises one release line per crate; {} resolves to {}; revise the probe",
                        dependency.name,
                        versions.join(" and ")
                    ));
                }
            };
            Ok(Line {
                dependency: dependency.clone(),
                resolved,
            })
        })
        .collect()
}

/// The lines that moved, one entry per moved line ([`Line::moved`]).
fn moved(lines: &[Line]) -> Vec<String> {
    lines.iter().filter_map(Line::moved).collect()
}

/// Which manifest and lockfile a build of the copy uses.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Lock {
    /// The relaxed manifest and the lockfile Cargo generated for it.
    Relaxed,
    /// The relaxed resolution, with each relaxed requirement that Cargo
    /// resolved raised to the line of the resolved version ([`PackageCopy::raise`]).
    Raised,
    /// The repository's manifest and `Cargo.lock`.
    Repository,
}

/// The outcome of a build by Cargo, as [`build_outcome`] reads it.
#[derive(Clone, Debug, PartialEq)]
enum Build {
    Compiles,
    /// The target names of the compiler errors, each name once.
    Errors(Vec<String>),
    /// Cargo failed without a compiler error.
    FailsWithoutCompilerError,
}

/// The part of a message of a build with `--message-format=json` read here.
#[derive(Deserialize)]
struct CargoMessage {
    reason: String,
    target: Option<Target>,
    message: Option<Diagnostic>,
}

#[derive(Deserialize)]
struct Target {
    name: String,
}

#[derive(Deserialize)]
struct Diagnostic {
    level: String,
    rendered: Option<String>,
}

/// The JSON messages in `stdout`, one per line; a line that is not one is
/// skipped.
fn cargo_messages(stdout: &[u8]) -> impl Iterator<Item = CargoMessage> + '_ {
    stdout
        .split(|byte| *byte == b'\n')
        .filter_map(|line| serde_json::from_slice(line).ok())
}

/// The outcome of a `cargo check` or `cargo test --no-run` with
/// `--message-format=json` that exited with `success` and printed `stdout`.
///
/// A failed build counts as [`Build::Errors`] only when Cargo printed a
/// `compiler-message` with the level `error`; it names the target of each such
/// message. Otherwise a failed build is [`Build::FailsWithoutCompilerError`].
fn build_outcome(success: bool, stdout: &[u8]) -> Build {
    if success {
        return Build::Compiles;
    }
    let mut targets: Vec<String> = Vec::new();
    for message in cargo_messages(stdout) {
        let (Some(target), Some(diagnostic)) = (message.target, message.message) else {
            continue;
        };
        if message.reason != "compiler-message" || diagnostic.level != "error" {
            continue;
        }
        if !targets.contains(&target.name) {
            targets.push(target.name);
        }
    }
    if targets.is_empty() {
        Build::FailsWithoutCompilerError
    } else {
        Build::Errors(targets)
    }
}

/// The outcome of a run of tests that built.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Tests {
    Pass,
    Fail,
}

/// The tests of this package that a step of the release-line probe builds
/// and runs.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Suite {
    /// [`FAMILY_SPEC`].
    FamilySpec,
    /// The tests that `cargo test --locked --all-features` runs.
    All,
}

/// The `cargo test` target and the libtest filter of the spec of this crate's
/// requirements on the ntex crates. The probe expects the spec to fail on
/// [`Lock::Relaxed`] and to pass on [`Lock::Raised`].
const FAMILY_SPEC: (&str, &str) = (
    "dependency_requirements",
    "expect_the_ntex_family::to_is_held_to_the_locked_release_lines",
);

/// The steps of the release-line probe that ask Cargo.
trait ReleaseLineRun {
    /// Relaxes the requirements ([`relaxed`]), checks the relaxed manifest
    /// ([`widened`]), resolves, and returns what moved ([`moved`]); prepares
    /// [`Lock::Relaxed`] and, when something moved, [`Lock::Raised`].
    fn resolve(&self) -> Result<Vec<String>, String>;
    /// Runs `cargo check --locked --all-features`.
    fn check(&self, lock: Lock) -> Build;
    /// Builds `suite` with `cargo test --no-run --locked --all-features`.
    fn build_tests(&self, lock: Lock, suite: Suite) -> Build;
    /// Runs `suite` after [`ReleaseLineRun::build_tests`] built it.
    fn run_tests(&self, lock: Lock, suite: Suite) -> Tests;
}

/// Builds `suite` on `lock` and, when it compiles, runs it.
fn tested(run: &impl ReleaseLineRun, lock: Lock, suite: Suite) -> Result<Tests, Build> {
    match run.build_tests(lock, suite) {
        Build::Compiles => Ok(run.run_tests(lock, suite)),
        failed => Err(failed),
    }
}

/// The verdict of the release-line probe: `Ok` when there is nothing to act
/// on, `Err` when the requirements can move to the newly resolved lines or
/// the probe did not run.
///
/// When no relaxed line moved, the probe stops after resolving. Otherwise it
/// runs `cargo check` on [`Lock::Raised`]; only when that compiles does it
/// build and run [`FAMILY_SPEC`] on [`Lock::Relaxed`] and [`Lock::Raised`],
/// and then the tests of `cargo test` on [`Lock::Raised`].
///
/// A build is read from Cargo's messages ([`build_outcome`]). A failed
/// `cargo check` or test build on [`Lock::Raised`] counts only with a
/// compiler error and only when the same build succeeds on the repository's
/// `Cargo.lock`; a failed test run on [`Lock::Raised`] counts only when the
/// same run passes there. [`FAMILY_SPEC`] has to build on both manifests,
/// fail on [`Lock::Relaxed`] and pass on [`Lock::Raised`]. Otherwise the probe
/// did not run.
///
/// A test run gives the probe its exit status and nothing else, so a run that
/// failed for a reason other than a failing test (a test that fails only
/// under load, a process the system stopped) on [`Lock::Raised`] and not on
/// the repository's `Cargo.lock` reads as tests that fail on the newly
/// resolved lines.
fn probe_release_lines(run: &impl ReleaseLineRun) -> Result<String, String> {
    let not_run = |reason: &str| Err(format!("the probe did not run: {reason}"));
    let lines = match run.resolve() {
        Err(reason) => return not_run(&reason),
        Ok(lines) if lines.is_empty() => {
            return Ok(
                "with the requirements relaxed, Cargo resolves each relaxed crate \
                       within its requirement"
                    .to_string(),
            );
        }
        Ok(lines) => lines.join(", "),
    };
    let resolved = format!("with the requirements relaxed, Cargo resolves {lines}");
    match run.check(Lock::Raised) {
        Build::Compiles => {}
        Build::FailsWithoutCompilerError => {
            return not_run("`cargo check` failed without a compiler error");
        }
        Build::Errors(targets) => {
            return match run.check(Lock::Repository) {
                Build::Compiles => Ok(format!(
                    "{resolved}; `cargo check --all-features` fails there in {} and passes on \
                     the repository's Cargo.lock",
                    targets.join(", ")
                )),
                _ => not_run("`cargo check` fails on the repository's Cargo.lock too"),
            };
        }
    }
    match tested(run, Lock::Relaxed, Suite::FamilySpec) {
        Ok(Tests::Fail) => {}
        Ok(Tests::Pass) => {
            return not_run(
                "the ntex family spec passed on the relaxed manifest; revise the probe",
            );
        }
        Err(_) => return not_run("the ntex family spec did not build on the relaxed manifest"),
    }
    match tested(run, Lock::Raised, Suite::FamilySpec) {
        Ok(Tests::Pass) => {}
        Ok(Tests::Fail) => return not_run("the ntex family spec failed on the raised manifest"),
        Err(_) => return not_run("the ntex family spec did not build on the raised manifest"),
    }
    match tested(run, Lock::Raised, Suite::All) {
        Ok(Tests::Pass) => Err(format!(
            "{resolved}; `cargo check --all-features` and `cargo test --all-features` pass \
             there: the requirements can move to these releases"
        )),
        Ok(Tests::Fail) => match tested(run, Lock::Repository, Suite::All) {
            Ok(Tests::Pass) => Ok(format!(
                "{resolved}; `cargo check --all-features` passes there, and \
                 `cargo test --all-features` fails there and passes on the repository's \
                 Cargo.lock"
            )),
            _ => not_run("`cargo test` fails on the repository's Cargo.lock too"),
        },
        Err(Build::Errors(targets)) => match run.build_tests(Lock::Repository, Suite::All) {
            Build::Compiles => Ok(format!(
                "{resolved}; `cargo check --all-features` passes there, and \
                 `cargo test --no-run --all-features` fails there in {} and passes on the \
                 repository's Cargo.lock",
                targets.join(", ")
            )),
            _ => not_run("`cargo test --no-run` fails on the repository's Cargo.lock too"),
        },
        Err(_) => not_run("`cargo test --no-run` failed without a compiler error"),
    }
}

/// The verdict of the `leptos_integration_utils` probe over the requirements
/// on that crate in this crate's manifest and the versions of it that Cargo
/// resolved for `leptos_integration_utils = "*"`: `Ok` when the resolved
/// version is within the requirement, `Err` when it is not or the probe did
/// not run.
///
/// The probe is written for one requirement on the crate and one resolved
/// version; otherwise it reports the one line that names the assumption.
fn probe_copy_range(
    requirements: &[&str],
    resolved: Result<Vec<&str>, String>,
) -> Result<String, String> {
    let not_run = |reason: &str| Err(format!("the probe did not run: {reason}"));
    let [requirement] = requirements else {
        return not_run(
            "the probe is written for one requirement on leptos_integration_utils; revise it",
        );
    };
    let resolved = match resolved {
        Err(reason) => return not_run(&reason),
        Ok(resolved) => resolved,
    };
    let [version] = resolved.as_slice() else {
        return not_run(
            "the probe is written for one resolved version of leptos_integration_utils; revise it",
        );
    };
    let parsed = Version::parse(version).expect("a lockfile records semver versions");
    let range = VersionReq::parse(requirement).expect("the manifest requirement parses");
    let found =
        format!("leptos_integration_utils {version}, the release Cargo resolves for \"*\", is");
    if range.matches(&parsed) {
        Ok(format!("{found} within {requirement}"))
    } else {
        Err(format!(
            "{found} outside {requirement}: compare it with this crate's page pipeline and \
             extend the range"
        ))
    }
}

/// A directory under the system temporary directory, removed when dropped.
struct Scratch(PathBuf);

impl Scratch {
    fn new(probe: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("upstream_releases_{probe}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("create the scratch directory");
        Self(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// `cargo` with `args` in `directory`, building into `target`.
fn cargo(directory: &Path, target: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO"));
    command
        .args(args)
        .current_dir(directory)
        .env("CARGO_TARGET_DIR", target);
    command
}

/// Runs `command`, its output going to this process's output; whether it
/// succeeded.
fn succeeds(mut command: Command) -> bool {
    command.status().expect("cargo runs").success()
}

fn dependencies_of(directory: &Path, target: &Path) -> Result<Vec<Dependency>, String> {
    let output = cargo(
        directory,
        target,
        &["metadata", "--no-deps", "--format-version=1"],
    )
    .stderr(Stdio::inherit())
    .output()
    .expect("cargo runs");
    if !output.status.success() {
        return Err("`cargo metadata` failed".to_string());
    }
    let metadata: Metadata =
        serde_json::from_slice(&output.stdout).expect("cargo metadata prints format 1");
    let [package] = metadata.packages.as_slice() else {
        return Err("the probe is written for a manifest of one package; revise it".to_string());
    };
    Ok(package.dependencies.clone())
}

fn locked_in(directory: &Path) -> Vec<Locked> {
    let lock = std::fs::read_to_string(directory.join("Cargo.lock")).expect("Cargo.lock is read");
    let lock: Lockfile = toml::from_str(&lock).expect("Cargo.lock is a lockfile");
    lock.package
}

/// A copy of the files git tracks in this repository, with its own target
/// directory and the saved manifest and lockfile of each [`Lock`] prepared so
/// far.
struct PackageCopy {
    scratch: Scratch,
    /// The [`Lock`] whose manifest and lockfile the package has.
    placed: Cell<Lock>,
}

impl PackageCopy {
    fn of_this_repository() -> Self {
        let scratch = Scratch::new("release_lines");
        let source = Path::new(env!("CARGO_MANIFEST_DIR"));
        let listed = Command::new("git")
            .args(["ls-files", "-z"])
            .current_dir(source)
            .output()
            .expect("git runs");
        assert!(
            listed.status.success(),
            "the probe copies the files git tracks; run it in a git checkout"
        );
        let package = scratch.0.join("package");
        for path in listed
            .stdout
            .split(|byte| *byte == 0)
            .filter(|path| !path.is_empty())
        {
            let path = std::str::from_utf8(path).expect("tracked paths are UTF-8");
            let to = package.join(path);
            std::fs::create_dir_all(to.parent().expect("a file in a directory"))
                .expect("create the directory of a copied file");
            std::fs::copy(source.join(path), to).expect("copy a tracked file");
        }
        let copy = Self {
            scratch,
            placed: Cell::new(Lock::Repository),
        };
        copy.save(Lock::Repository);
        copy
    }

    fn package(&self) -> PathBuf {
        self.scratch.0.join("package")
    }

    fn target(&self) -> PathBuf {
        self.scratch.0.join("target")
    }

    fn saved_path(scratch: &Path, lock: Lock, name: &str) -> PathBuf {
        scratch.join(format!("{lock:?}.{name}"))
    }

    /// Saves the package's manifest and lockfile as those of `lock`.
    fn save(&self, lock: Lock) {
        for name in ["Cargo.toml", "Cargo.lock"] {
            std::fs::copy(
                self.package().join(name),
                Self::saved_path(&self.scratch.0, lock, name),
            )
            .expect("save the manifest and lockfile");
        }
        self.placed.set(lock);
    }

    /// Gives the package the saved manifest and lockfile of `lock` unless it
    /// has them, so that running tests after building them on the same `lock`
    /// does not touch the files.
    fn put(&self, lock: Lock) {
        if self.placed.get() == lock {
            return;
        }
        for name in ["Cargo.toml", "Cargo.lock"] {
            std::fs::copy(
                Self::saved_path(&self.scratch.0, lock, name),
                self.package().join(name),
            )
            .expect("restore the manifest and lockfile");
        }
        self.placed.set(lock);
    }

    fn cargo(&self, args: &[&str]) -> Command {
        cargo(&self.package(), &self.target(), args)
    }

    /// Runs `cargo` with `args` and `--message-format=json`, prints the
    /// compiler's diagnostics and returns [`build_outcome`].
    fn build(&self, args: &[&str]) -> Build {
        let output = self
            .cargo(args)
            .arg("--message-format=json")
            .stderr(Stdio::inherit())
            .output()
            .expect("cargo runs");
        for message in cargo_messages(&output.stdout) {
            if let Some(rendered) = message.message.and_then(|diagnostic| diagnostic.rendered) {
                eprint!("{rendered}");
            }
        }
        build_outcome(output.status.success(), &output.stdout)
    }

    /// Raises each relaxed requirement that Cargo resolved to `~` on the
    /// resolved version, in the table and with the features the manifest gave
    /// it; a requirement Cargo did not resolve stays relaxed.
    fn raise(&self, lines: &[Line]) -> Result<(), String> {
        for Line {
            dependency,
            resolved,
        } in lines
        {
            let Some(version) = resolved else { continue };
            let comparator = Comparator {
                op: Op::Tilde,
                major: version.major,
                minor: Some(version.minor),
                patch: Some(version.patch),
                pre: version.pre.clone(),
            };
            let crate_requirement = format!("{}@{comparator}", dependency.name);
            let mut args = vec!["add", crate_requirement.as_str()];
            if let Some(target) = &dependency.target {
                args.extend(["--target", target]);
            }
            if !dependency.uses_default_features {
                args.push("--no-default-features");
            }
            let features = dependency.features.join(",");
            if !features.is_empty() {
                args.extend(["--features", &features]);
            }
            if !succeeds(self.cargo(&args)) {
                return Err(format!("`cargo add {crate_requirement}` failed"));
            }
        }
        Ok(())
    }
}

impl ReleaseLineRun for PackageCopy {
    fn resolve(&self) -> Result<Vec<String>, String> {
        let relaxed = relaxed(&dependencies_of(&self.package(), &self.target())?)?;
        let held: Vec<&str> = relaxed
            .iter()
            .filter(|dependency| dependency.target.as_deref() == Some(HOLDING_TABLE))
            .map(|dependency| dependency.name.as_str())
            .collect();
        if !held.is_empty() {
            let mut args = vec!["remove", "--target", HOLDING_TABLE];
            args.extend(&held);
            if !succeeds(self.cargo(&args)) {
                return Err(format!("`cargo remove --target {HOLDING_TABLE}` failed"));
            }
        }
        let carets: Vec<String> = relaxed
            .iter()
            .filter(|dependency| dependency.target.as_deref() != Some(HOLDING_TABLE))
            .map(|dependency| {
                let comparator = tilde(&dependency.req).expect("a relaxed requirement is ~");
                format!("{}@{}", dependency.name, with_op(&comparator, Op::Caret))
            })
            .collect();
        if !carets.is_empty() {
            let mut args = vec!["add"];
            args.extend(carets.iter().map(String::as_str));
            if !succeeds(self.cargo(&args)) {
                return Err("`cargo add` of the caret requirements failed".to_string());
            }
        }
        widened(&relaxed, &dependencies_of(&self.package(), &self.target())?)?;
        if !succeeds(self.cargo(&["generate-lockfile"])) {
            return Err("`cargo generate-lockfile` failed".to_string());
        }
        self.save(Lock::Relaxed);
        let mut resolved = locked_in(&self.package());
        let lines = lines(&relaxed, &resolved)?;
        let moved = moved(&lines);
        if moved.is_empty() {
            return Ok(moved);
        }
        self.raise(&lines)?;
        let mut raised = locked_in(&self.package());
        resolved.sort();
        raised.sort();
        if raised != resolved {
            return Err("raising the requirements changed the versions Cargo resolved".to_string());
        }
        self.save(Lock::Raised);
        Ok(moved)
    }

    fn check(&self, lock: Lock) -> Build {
        self.put(lock);
        self.build(&["check", "--locked", "--all-features"])
    }

    fn build_tests(&self, lock: Lock, suite: Suite) -> Build {
        self.put(lock);
        let mut args = vec!["test", "--locked", "--all-features", "--no-run"];
        if suite == Suite::FamilySpec {
            args.extend(["--test", FAMILY_SPEC.0]);
        }
        self.build(&args)
    }

    fn run_tests(&self, lock: Lock, suite: Suite) -> Tests {
        self.put(lock);
        let mut args = vec!["test", "--locked", "--all-features"];
        if suite == Suite::FamilySpec {
            args.extend(["--test", FAMILY_SPEC.0, "--", "--exact", FAMILY_SPEC.1]);
        }
        if succeeds(self.cargo(&args)) {
            Tests::Pass
        } else {
            Tests::Fail
        }
    }
}

/// Runs [`probe_release_lines`] on a copy of this package and fails with its
/// `Err`.
#[test]
#[ignore = "resolves from crates.io and may build a copy of this package"]
fn probe_the_release_lines() {
    let verdict = probe_release_lines(&PackageCopy::of_this_repository());
    println!("{verdict:?}");
    if let Err(reason) = verdict {
        panic!("{reason}");
    }
}

/// Resolves `leptos_integration_utils = "*"` in an empty package and compares
/// the version with this crate's requirement on that crate. Fails with the
/// `Err` of [`probe_copy_range`].
#[test]
#[ignore = "resolves from crates.io"]
fn probe_the_leptos_integration_utils_releases() {
    let scratch = Scratch::new("copy_range");
    let target = scratch.0.join("target");
    let requirements: Vec<String> = dependencies_of(Path::new(env!("CARGO_MANIFEST_DIR")), &target)
        .expect("this crate's manifest is read")
        .into_iter()
        .filter(|dependency| dependency.name == "leptos_integration_utils")
        .map(|dependency| dependency.req)
        .collect();
    let package = scratch.0.join("package");
    std::fs::create_dir_all(package.join("src")).expect("create the empty package");
    std::fs::write(package.join("src/lib.rs"), "").expect("write the empty package");
    std::fs::write(
        package.join("Cargo.toml"),
        "[package]\nname = \"probe\"\nversion = \"0.0.0\"\nedition = \"2021\"\n\n\
         [dependencies]\nleptos_integration_utils = \"*\"\n\n[workspace]\n",
    )
    .expect("write the empty package");
    let resolved = if succeeds(cargo(&package, &target, &["generate-lockfile"])) {
        Ok(locked_in(&package)
            .into_iter()
            .filter(|locked| locked.name == "leptos_integration_utils")
            .map(|locked| locked.version)
            .collect::<Vec<_>>())
    } else {
        Err("`cargo generate-lockfile` failed".to_string())
    };
    let requirements: Vec<&str> = requirements.iter().map(String::as_str).collect();
    let verdict = probe_copy_range(
        &requirements,
        resolved
            .as_ref()
            .map(|versions| versions.iter().map(String::as_str).collect())
            .map_err(Clone::clone),
    );
    println!("{verdict:?}");
    if let Err(reason) = verdict {
        panic!("{reason}");
    }
}

/// What Cargo did at each step of a release-line probe, as the specs set it.
struct Observed {
    resolution: Result<Vec<String>, String>,
    raised_check: Build,
    repository_check: Build,
    relaxed_family_spec_build: Build,
    relaxed_family_spec: Tests,
    raised_family_spec_build: Build,
    raised_family_spec: Tests,
    raised_tests_build: Build,
    raised_tests: Tests,
    repository_tests_build: Build,
    repository_tests: Tests,
}

impl ReleaseLineRun for Observed {
    fn resolve(&self) -> Result<Vec<String>, String> {
        self.resolution.clone()
    }

    fn check(&self, lock: Lock) -> Build {
        match lock {
            Lock::Relaxed => panic!("the probe does not check the relaxed manifest"),
            Lock::Raised => self.raised_check.clone(),
            Lock::Repository => self.repository_check.clone(),
        }
    }

    fn build_tests(&self, lock: Lock, suite: Suite) -> Build {
        match (lock, suite) {
            (Lock::Relaxed, Suite::FamilySpec) => self.relaxed_family_spec_build.clone(),
            (Lock::Raised, Suite::FamilySpec) => self.raised_family_spec_build.clone(),
            (Lock::Raised, Suite::All) => self.raised_tests_build.clone(),
            (Lock::Repository, Suite::All) => self.repository_tests_build.clone(),
            _ => panic!("the probe does not build {suite:?} on {lock:?}"),
        }
    }

    fn run_tests(&self, lock: Lock, suite: Suite) -> Tests {
        assert_eq!(
            self.build_tests(lock, suite),
            Build::Compiles,
            "the probe runs {suite:?} on {lock:?} only after it built"
        );
        match (lock, suite) {
            (Lock::Relaxed, Suite::FamilySpec) => self.relaxed_family_spec,
            (Lock::Raised, Suite::FamilySpec) => self.raised_family_spec,
            (Lock::Raised, Suite::All) => self.raised_tests,
            (Lock::Repository, Suite::All) => self.repository_tests,
            _ => panic!("the probe does not run {suite:?} on {lock:?}"),
        }
    }
}

/// A normal, non-optional, unrenamed dependency with default features.
fn dependency(name: &str, req: &str, target: Option<&str>) -> Dependency {
    Dependency {
        name: name.to_string(),
        req: req.to_string(),
        kind: None,
        rename: None,
        optional: false,
        uses_default_features: true,
        features: Vec::new(),
        target: target.map(str::to_string),
    }
}

fn locked(name: &str, version: &str) -> Locked {
    Locked {
        name: name.to_string(),
        version: version.to_string(),
    }
}

lets_expect! {
    expect(probe_release_lines(&observed)) as the_release_line_probe {
        let resolution: Result<Vec<String>, String> =
            Ok(vec!["ntex-http 1.3.0 (requirement ~1.2.0)".to_string()]);
        let raised_check = Build::Compiles;
        let repository_check = Build::Compiles;
        let relaxed_family_spec_build = Build::Compiles;
        let relaxed_family_spec = Tests::Fail;
        let raised_family_spec_build = Build::Compiles;
        let raised_family_spec = Tests::Pass;
        let raised_tests_build = Build::Compiles;
        let raised_tests = Tests::Pass;
        let repository_tests_build = Build::Compiles;
        let repository_tests = Tests::Pass;
        let observed = Observed {
            resolution,
            raised_check,
            repository_check,
            relaxed_family_spec_build,
            relaxed_family_spec,
            raised_family_spec_build,
            raised_family_spec,
            raised_tests_build,
            raised_tests,
            repository_tests_build,
            repository_tests,
        };

        when cargo_does_not_resolve_the_relaxed_manifest {
            let resolution: Result<Vec<String>, String> =
                Err("`cargo generate-lockfile` failed".to_string());
            to reports_that_it_did_not_run {
                equal(Err("the probe did not run: `cargo generate-lockfile` failed".to_string()))
            }
        }

        when every_relaxed_crate_resolves_within_its_requirement {
            let resolution: Result<Vec<String>, String> = Ok(Vec::new());
            to reports_nothing_to_act_on {
                equal(Ok("with the requirements relaxed, Cargo resolves each relaxed crate within its requirement".to_string()))
            }
        }

        when a_line_moves {
            when the_new_lines_compile {
                when the_family_spec_does_not_build_on_the_relaxed_manifest {
                    when with_a_compiler_error {
                        let relaxed_family_spec_build = Build::Errors(vec!["dependency_requirements".to_string()]);
                        to reports_that_it_did_not_run {
                            equal(Err("the probe did not run: the ntex family spec did not build on the relaxed manifest".to_string()))
                        }
                    }

                    when without_a_compiler_error {
                        let relaxed_family_spec_build = Build::FailsWithoutCompilerError;
                        to reports_that_it_did_not_run {
                            equal(Err("the probe did not run: the ntex family spec did not build on the relaxed manifest".to_string()))
                        }
                    }
                }

                when the_family_spec_passes_on_the_relaxed_manifest {
                    let relaxed_family_spec = Tests::Pass;
                    to reports_that_it_did_not_run {
                        equal(Err("the probe did not run: the ntex family spec passed on the relaxed manifest; revise the probe".to_string()))
                    }
                }

                when the_family_spec_does_not_build_on_the_raised_manifest {
                    when with_a_compiler_error {
                        let raised_family_spec_build = Build::Errors(vec!["dependency_requirements".to_string()]);
                        to reports_that_it_did_not_run {
                            equal(Err("the probe did not run: the ntex family spec did not build on the raised manifest".to_string()))
                        }
                    }

                    when without_a_compiler_error {
                        let raised_family_spec_build = Build::FailsWithoutCompilerError;
                        to reports_that_it_did_not_run {
                            equal(Err("the probe did not run: the ntex family spec did not build on the raised manifest".to_string()))
                        }
                    }
                }

                when the_family_spec_fails_on_the_raised_manifest {
                    let raised_family_spec = Tests::Fail;
                    to reports_that_it_did_not_run {
                        equal(Err("the probe did not run: the ntex family spec failed on the raised manifest".to_string()))
                    }
                }

                when they_pass_the_tests {
                    to reports_that_the_requirements_can_move {
                        equal(Err("with the requirements relaxed, Cargo resolves ntex-http 1.3.0 (requirement ~1.2.0); `cargo check --all-features` and `cargo test --all-features` pass there: the requirements can move to these releases".to_string()))
                    }
                }

                when they_fail_the_tests {
                    let raised_tests = Tests::Fail;

                    when the_repository_lockfile_passes_them {
                        to reports_nothing_to_act_on {
                            equal(Ok("with the requirements relaxed, Cargo resolves ntex-http 1.3.0 (requirement ~1.2.0); `cargo check --all-features` passes there, and `cargo test --all-features` fails there and passes on the repository's Cargo.lock".to_string()))
                        }
                    }

                    when the_repository_lockfile_fails_them_too {
                        let repository_tests = Tests::Fail;
                        to reports_that_it_did_not_run {
                            equal(Err("the probe did not run: `cargo test` fails on the repository's Cargo.lock too".to_string()))
                        }
                    }

                    when the_tests_do_not_build_on_the_repository_lockfile {
                        let repository_tests_build = Build::FailsWithoutCompilerError;
                        to reports_that_it_did_not_run {
                            equal(Err("the probe did not run: `cargo test` fails on the repository's Cargo.lock too".to_string()))
                        }
                    }
                }

                when their_tests_have_a_compiler_error {
                    let raised_tests_build = Build::Errors(vec!["websocket".to_string()]);

                    when the_repository_lockfile_builds_the_tests {
                        to names_the_target_that_fails {
                            equal(Ok("with the requirements relaxed, Cargo resolves ntex-http 1.3.0 (requirement ~1.2.0); `cargo check --all-features` passes there, and `cargo test --no-run --all-features` fails there in websocket and passes on the repository's Cargo.lock".to_string()))
                        }
                    }

                    when the_repository_lockfile_has_a_compiler_error_too {
                        let repository_tests_build = Build::Errors(vec!["websocket".to_string()]);
                        to reports_that_it_did_not_run {
                            equal(Err("the probe did not run: `cargo test --no-run` fails on the repository's Cargo.lock too".to_string()))
                        }
                    }

                    when the_repository_lockfile_fails_without_a_compiler_error {
                        let repository_tests_build = Build::FailsWithoutCompilerError;
                        to reports_that_it_did_not_run {
                            equal(Err("the probe did not run: `cargo test --no-run` fails on the repository's Cargo.lock too".to_string()))
                        }
                    }
                }

                when their_tests_fail_to_build_without_a_compiler_error {
                    let raised_tests_build = Build::FailsWithoutCompilerError;
                    to reports_that_it_did_not_run {
                        equal(Err("the probe did not run: `cargo test --no-run` failed without a compiler error".to_string()))
                    }
                }
            }

            when the_new_lines_do_not_compile {
                let raised_check = Build::Errors(vec!["ntex".to_string()]);

                when the_repository_lockfile_compiles {
                    to names_the_crate_that_fails {
                        equal(Ok("with the requirements relaxed, Cargo resolves ntex-http 1.3.0 (requirement ~1.2.0); `cargo check --all-features` fails there in ntex and passes on the repository's Cargo.lock".to_string()))
                    }
                }

                when the_repository_lockfile_has_a_compiler_error_too {
                    let repository_check = Build::Errors(vec!["leptos_ntex_unofficial".to_string()]);
                    to reports_that_it_did_not_run {
                        equal(Err("the probe did not run: `cargo check` fails on the repository's Cargo.lock too".to_string()))
                    }
                }

                when the_repository_lockfile_fails_without_a_compiler_error {
                    let repository_check = Build::FailsWithoutCompilerError;
                    to reports_that_it_did_not_run {
                        equal(Err("the probe did not run: `cargo check` fails on the repository's Cargo.lock too".to_string()))
                    }
                }
            }

            when the_check_fails_without_a_compiler_error {
                let raised_check = Build::FailsWithoutCompilerError;
                to reports_that_it_did_not_run {
                    equal(Err("the probe did not run: `cargo check` failed without a compiler error".to_string()))
                }
            }
        }

        when two_lines_move_and_two_crates_fail {
            let resolution: Result<Vec<String>, String> = Ok(vec![
                "ntex-http 1.3.0 (requirement ~1.2.0)".to_string(),
                "ntex-bytes 1.10.0 (requirement ~1.9.0)".to_string(),
            ]);
            let raised_check = Build::Errors(vec!["ntex".to_string(), "ntex_net".to_string()]);
            to names_both_lines_and_both_crates {
                equal(Ok("with the requirements relaxed, Cargo resolves ntex-http 1.3.0 (requirement ~1.2.0), ntex-bytes 1.10.0 (requirement ~1.9.0); `cargo check --all-features` fails there in ntex, ntex_net and passes on the repository's Cargo.lock".to_string()))
            }
        }
    }

    // Each stdout under tests/cargo_build_output/ was printed by Cargo 1.99.0
    // with `--locked --all-features --message-format=json`: by `cargo check`
    // under check/ and by `cargo test --no-run` under test_no_run/. The
    // context describes what was built.
    expect(build_outcome(success, stdout)) as the_build_outcome {
        let success = true;
        let stdout: &[u8] = include_bytes!("cargo_build_output/check/compiles.jsonl");

        to is_that_it_compiles { equal(Build::Compiles) }

        when the_build_fails {
            let success = false;

            when cargo_stops_before_compiling {
                let stdout: &[u8] = b"";
                to is_a_failure_without_a_compiler_error { equal(Build::FailsWithoutCompilerError) }
            }

            when a_library_has_two_errors {
                let stdout: &[u8] = include_bytes!("cargo_build_output/check/two_errors_in_one_library.jsonl");
                to names_its_target_once { equal(Build::Errors(vec!["errors".to_string()])) }
            }

            when two_libraries_have_errors {
                let stdout: &[u8] = include_bytes!("cargo_build_output/check/errors_in_two_libraries.jsonl");
                to names_both_targets_in_the_order_cargo_printed_them {
                    equal(Build::Errors(vec!["second".to_string(), "first".to_string()]))
                }
            }

            when a_package_with_a_hyphen_in_its_name_has_an_error {
                let stdout: &[u8] = include_bytes!("cargo_build_output/check/error_in_a_hyphenated_package.jsonl");
                to names_the_library_target { equal(Build::Errors(vec!["hyphenated_name".to_string()])) }
            }

            when a_build_script_has_an_error {
                let stdout: &[u8] = include_bytes!("cargo_build_output/check/error_in_a_build_script.jsonl");
                to names_the_build_script_target { equal(Build::Errors(vec!["build-script-build".to_string()])) }
            }

            when a_member_warns_and_then_a_build_script_exits_with_a_failure {
                let stdout: &[u8] = include_bytes!("cargo_build_output/check/warning_then_failing_build_script.jsonl");
                to is_a_failure_without_a_compiler_error { equal(Build::FailsWithoutCompilerError) }
            }

            when an_integration_test_has_an_error {
                let stdout: &[u8] = include_bytes!("cargo_build_output/test_no_run/error_in_an_integration_test.jsonl");
                to names_the_test_target { equal(Build::Errors(vec!["fails".to_string()])) }
            }
        }
    }

    expect(relaxed(&dependencies)) as the_relaxed_dependencies {
        let dependencies = vec![
            dependency("ntex", "~3.12.3", None),
            dependency("mime", "^0.3.17", None),
            dependency("rustix", "~1.1.4", Some("cfg(unix)")),
            dependency("ntex-http", "~1.2.0", Some("cfg(any())")),
        ];

        to are_the_tilde_requirements_and_the_holding_table {
            equal(Ok(vec![
                dependency("ntex", "~3.12.3", None),
                dependency("rustix", "~1.1.4", Some("cfg(unix)")),
                dependency("ntex-http", "~1.2.0", Some("cfg(any())")),
            ]))
        }

        when a_holding_table_entry_is_a_caret_requirement {
            let dependencies = vec![dependency("ntex-http", "^1.2.0", Some("cfg(any())"))];
            to names_the_assumption {
                equal(Err("the probe is written for normal, non-optional, unrenamed dependencies required with one ~ comparator; revise it for ntex-http = \"^1.2.0\"".to_string()))
            }
        }

        when a_holding_table_entry_is_an_exact_requirement {
            let dependencies = vec![dependency("ntex-http", "=1.2.0", Some("cfg(any())"))];
            to names_the_assumption {
                equal(Err("the probe is written for normal, non-optional, unrenamed dependencies required with one ~ comparator; revise it for ntex-http = \"=1.2.0\"".to_string()))
            }
        }

        when an_exact_requirement_is_outside_the_holding_table {
            when it_is_a_normal_dependency {
                let dependencies = vec![
                    dependency("ntex", "=3.12.3", None),
                    dependency("mime", "^0.3.17", None),
                ];
                to names_the_assumption {
                    equal(Err("the probe is written for normal, non-optional, unrenamed dependencies required with one ~ comparator; revise it for ntex = \"=3.12.3\"".to_string()))
                }
            }

            when it_is_in_a_platform_table {
                let dependencies = vec![dependency("rustix", "=1.1.4", Some("cfg(unix)"))];
                to names_the_assumption {
                    equal(Err("the probe is written for normal, non-optional, unrenamed dependencies required with one ~ comparator; revise it for rustix = \"=1.1.4\"".to_string()))
                }
            }

            when it_is_a_dev_dependency {
                let dependencies = vec![Dependency {
                    kind: Some("dev".to_string()),
                    ..dependency("ntex", "=3.12.3", None)
                }];
                to names_the_assumption {
                    equal(Err("the probe is written for normal, non-optional, unrenamed dependencies required with one ~ comparator; revise it for ntex = \"=3.12.3\"".to_string()))
                }
            }

            when it_is_on_a_crate_outside_the_ntex_family {
                let dependencies = vec![dependency("mime", "=0.3.17", None)];
                to names_the_assumption {
                    equal(Err("the probe is written for normal, non-optional, unrenamed dependencies required with one ~ comparator; revise it for mime = \"=0.3.17\"".to_string()))
                }
            }
        }

        when a_requirement_has_a_tilde_and_another_comparator {
            let dependencies = vec![dependency("ntex-http", "~1.2.0, <1.2.5", Some("cfg(any())"))];
            to names_the_assumption {
                equal(Err("the probe is written for normal, non-optional, unrenamed dependencies required with one ~ comparator; revise it for ntex-http = \"~1.2.0, <1.2.5\"".to_string()))
            }
        }

        when a_tilde_requirement_is_a_dev_dependency {
            let dependencies = vec![Dependency {
                kind: Some("dev".to_string()),
                ..dependency("ntex", "~3.12.3", None)
            }];
            to names_the_assumption {
                equal(Err("the probe is written for normal, non-optional, unrenamed dependencies required with one ~ comparator; revise it for ntex = \"~3.12.3\"".to_string()))
            }
        }

        when a_tilde_requirement_is_optional {
            let dependencies = vec![Dependency {
                optional: true,
                ..dependency("ntex", "~3.12.3", None)
            }];
            to names_the_assumption {
                equal(Err("the probe is written for normal, non-optional, unrenamed dependencies required with one ~ comparator; revise it for ntex = \"~3.12.3\"".to_string()))
            }
        }

        when a_tilde_requirement_is_renamed {
            let dependencies = vec![Dependency {
                rename: Some("web".to_string()),
                ..dependency("ntex", "~3.12.3", None)
            }];
            to names_the_assumption {
                equal(Err("the probe is written for normal, non-optional, unrenamed dependencies required with one ~ comparator; revise it for ntex = \"~3.12.3\"".to_string()))
            }
        }
    }

    // `manifest` stands for the dependencies that `cargo metadata --no-deps`
    // reads from the manifest after the probe relaxed it.
    expect(widened(&relaxed, &manifest)) as the_relaxing {
        let relaxed = vec![dependency("ntex-http", "~1.2.0", Some("cfg(any())"))];
        let manifest = vec![dependency("mime", "^0.3.17", None)];

        when the_holding_table_entry_is_removed {
            to admits_the_next_minor_line { equal(Ok(())) }
        }

        when the_holding_table_entry_is_left {
            let manifest = vec![
                dependency("mime", "^0.3.17", None),
                dependency("ntex-http", "~1.2.0", Some("cfg(any())")),
            ];
            to names_the_entry_that_excludes_it {
                equal(Err("the relaxed manifest does not admit ntex-http 1.3.0: ntex-http = \"~1.2.0\" (target cfg(any())); revise the probe".to_string()))
            }
        }

        when a_requirement_is_rewritten_in_place {
            when its_major_is_one_or_more {
                let relaxed = vec![dependency("ntex", "~3.12.3", None)];
                let manifest = vec![dependency("ntex", "^3.12.3", None)];
                to admits_the_next_minor_line { equal(Ok(())) }
            }

            when it_is_a_prerelease {
                let relaxed = vec![dependency("ntex", "~3.13.0-beta.1", None)];
                let manifest = vec![dependency("ntex", "^3.13.0-beta.1", None)];
                to admits_the_next_minor_line { equal(Ok(())) }
            }

            when its_major_is_zero {
                let relaxed = vec![dependency("ntex-io-uring", "~0.7.120", None)];
                let manifest = vec![dependency("ntex-io-uring", "^0.7.120", None)];
                to names_the_entry_that_excludes_it {
                    equal(Err("the relaxed manifest does not admit ntex-io-uring 0.8.0: ntex-io-uring = \"^0.7.120\"; revise the probe".to_string()))
                }
            }

            when its_major_and_minor_are_zero {
                let relaxed = vec![dependency("unstable", "~0.0.3", None)];
                let manifest = vec![dependency("unstable", "^0.0.3", None)];
                to names_the_entry_that_excludes_it {
                    equal(Err("the relaxed manifest does not admit unstable 0.1.0: unstable = \"^0.0.3\"; revise the probe".to_string()))
                }
            }

            when it_names_no_minor {
                let relaxed = vec![dependency("unstable", "~1", None)];
                let manifest = vec![dependency("unstable", "^1", None)];
                to names_the_assumption {
                    equal(Err("the probe is written for ~ requirements that exclude the next minor line; revise it for unstable = \"~1\", which admits 1.1.0".to_string()))
                }
            }

            when it_names_major_zero_and_no_minor {
                let relaxed = vec![dependency("unstable", "~0", None)];
                let manifest = vec![dependency("unstable", "^0", None)];
                to names_the_assumption {
                    equal(Err("the probe is written for ~ requirements that exclude the next minor line; revise it for unstable = \"~0\", which admits 0.1.0".to_string()))
                }
            }
        }

        when a_platform_entry_is_left_beside_the_added_entry {
            let relaxed = vec![Dependency {
                features: vec!["fs".to_string()],
                ..dependency("rustix", "~1.1.4", Some("cfg(unix)"))
            }];
            let manifest = vec![
                dependency("rustix", "^1.1.4", None),
                Dependency {
                    features: vec!["fs".to_string()],
                    ..dependency("rustix", "~1.1.4", Some("cfg(unix)"))
                },
            ];
            to names_the_entry_that_excludes_it {
                equal(Err("the relaxed manifest does not admit rustix 1.2.0: rustix = \"~1.1.4\" (target cfg(unix)); revise the probe".to_string()))
            }
        }

        when an_entry_of_another_kind_excludes_the_next_minor_line {
            let relaxed = vec![dependency("ntex", "~3.12.3", None)];
            let manifest = vec![
                dependency("ntex", "^3.12.3", None),
                Dependency {
                    kind: Some("dev".to_string()),
                    ..dependency("ntex", "<3.13", None)
                },
            ];
            to names_the_entry_that_excludes_it {
                equal(Err("the relaxed manifest does not admit ntex 3.13.0: ntex = \"<3.13\" (kind dev); revise the probe".to_string()))
            }
        }
    }

    expect(lines(&relaxed, &resolved).map(|lines| moved(&lines))) as the_moved_lines {
        let relaxed = vec![dependency("ntex-http", "~1.2.0", Some("cfg(any())"))];
        let resolved = vec![locked("ntex-http", "1.2.0")];

        to are_none { equal(Ok(Vec::<String>::new())) }

        when a_later_patch_of_the_line_resolves {
            let resolved = vec![locked("ntex-http", "1.2.7")];
            to are_none { equal(Ok(Vec::<String>::new())) }
        }

        when the_next_minor_line_resolves {
            let resolved = vec![locked("ntex-http", "1.3.0")];
            to name_it { equal(Ok(vec!["ntex-http 1.3.0 (requirement ~1.2.0)".to_string()])) }
        }

        when a_prerelease_of_the_next_minor_line_resolves {
            let resolved = vec![locked("ntex-http", "1.3.0-rc.1")];
            to name_it { equal(Ok(vec!["ntex-http 1.3.0-rc.1 (requirement ~1.2.0)".to_string()])) }
        }

        when the_next_major_line_resolves {
            let resolved = vec![locked("ntex-http", "2.0.0")];
            to name_it { equal(Ok(vec!["ntex-http 2.0.0 (requirement ~1.2.0)".to_string()])) }
        }

        when an_earlier_line_resolves {
            let resolved = vec![locked("ntex-http", "1.1.9")];
            to name_it { equal(Ok(vec!["ntex-http 1.1.9 (requirement ~1.2.0)".to_string()])) }
        }

        when the_crate_is_not_resolved {
            let resolved = vec![locked("ntex-bytes", "1.9.0")];
            to name_it { equal(Ok(vec!["ntex-http not resolved (requirement ~1.2.0)".to_string()])) }
        }

        when two_versions_of_the_crate_resolve {
            let resolved = vec![locked("ntex-http", "1.2.0"), locked("ntex-http", "2.0.0")];
            to names_the_assumption {
                equal(Err("the probe raises one release line per crate; ntex-http resolves to 1.2.0 and 2.0.0; revise the probe".to_string()))
            }
        }
    }

    expect(probe_copy_range(&requirements, resolved)) as the_copy_range_probe {
        let requirements = vec![">=0.8.8, <=0.8.9"];
        let resolved: Result<Vec<&str>, String> = Ok(vec!["0.8.9"]);

        to reports_the_release_within_the_range {
            equal(Ok("leptos_integration_utils 0.8.9, the release Cargo resolves for \"*\", is within >=0.8.8, <=0.8.9".to_string()))
        }

        when the_lower_bound_resolves {
            let resolved: Result<Vec<&str>, String> = Ok(vec!["0.8.8"]);
            to reports_the_release_within_the_range {
                equal(Ok("leptos_integration_utils 0.8.8, the release Cargo resolves for \"*\", is within >=0.8.8, <=0.8.9".to_string()))
            }
        }

        when the_next_patch_release_resolves {
            let resolved: Result<Vec<&str>, String> = Ok(vec!["0.8.10"]);
            to asks_to_compare_and_extend_the_range {
                equal(Err("leptos_integration_utils 0.8.10, the release Cargo resolves for \"*\", is outside >=0.8.8, <=0.8.9: compare it with this crate's page pipeline and extend the range".to_string()))
            }
        }

        when the_next_minor_release_resolves {
            let resolved: Result<Vec<&str>, String> = Ok(vec!["0.9.0"]);
            to asks_to_compare_and_extend_the_range {
                equal(Err("leptos_integration_utils 0.9.0, the release Cargo resolves for \"*\", is outside >=0.8.8, <=0.8.9: compare it with this crate's page pipeline and extend the range".to_string()))
            }
        }

        when cargo_does_not_resolve {
            let resolved: Result<Vec<&str>, String> = Err("`cargo generate-lockfile` failed".to_string());
            to reports_that_it_did_not_run {
                equal(Err("the probe did not run: `cargo generate-lockfile` failed".to_string()))
            }
        }

        when two_versions_resolve {
            let resolved: Result<Vec<&str>, String> = Ok(vec!["0.8.9", "0.9.0"]);
            to names_the_assumption {
                equal(Err("the probe did not run: the probe is written for one resolved version of leptos_integration_utils; revise it".to_string()))
            }
        }

        when the_manifest_has_no_requirement_on_the_crate {
            let requirements: Vec<&str> = Vec::new();
            to names_the_assumption {
                equal(Err("the probe did not run: the probe is written for one requirement on leptos_integration_utils; revise it".to_string()))
            }
        }

        when the_manifest_has_two_requirements_on_the_crate {
            let requirements = vec![">=0.8.8, <=0.8.9", "^0.8.8"];
            to names_the_assumption {
                equal(Err("the probe did not run: the probe is written for one requirement on leptos_integration_utils; revise it".to_string()))
            }
        }
    }
}
