//! The requirements this crate's manifest places on the ntex crates and on
//! `leptos_integration_utils`, compared with the versions in `Cargo.lock`.
//!
//! Each check, [`unheld_ntex_crates_in`] and [`unbounded_integration_utils_in`],
//! is written for one area, which its documentation names; both share the area
//! of [`package_and_lock`]. Outside its area a check reports the single line
//! `the rule assumes <condition>; revisit it` and checks nothing else.
//!
//! Cargo reads the manifest, the `toml` crate reads `Cargo.lock`, and the
//! `semver` crate reads versions and requirements.

use lets_expect::*;
use semver::{Op, Version, VersionReq};
use serde::Deserialize;
use std::{
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};

/// The part of the output of `cargo metadata --format-version 1` read here.
#[derive(Deserialize)]
struct Metadata {
    packages: Vec<Package>,
}

#[derive(Deserialize)]
struct Package {
    manifest_path: PathBuf,
    dependencies: Vec<Dependency>,
}

#[derive(Deserialize)]
struct Dependency {
    name: String,
    req: String,
    kind: Option<String>,
    optional: bool,
}

/// The part of `Cargo.lock` read here.
#[derive(Deserialize)]
struct Lockfile {
    package: Vec<Locked>,
}

#[derive(Deserialize)]
struct Locked {
    name: String,
    version: String,
}

/// Whether `name` is an ntex crate: `ntex` itself or a name that starts with
/// `ntex-`.
fn in_family(name: &str) -> bool {
    name == "ntex" || name.starts_with("ntex-")
}

/// Whether `requirement` holds a crate locked at `locked` to its release
/// line: `semver::VersionReq::parse` reads it as exactly one comparator, and
/// that comparator is either `Op::Exact` with the version of `locked` without
/// its build metadata, or `Op::Tilde` with the major number of `locked` and
/// `Some` of its minor number, where the requirement matches `locked`.
fn holds_the_locked_line(requirement: &str, locked: &Version) -> bool {
    let Ok(requirement) = VersionReq::parse(requirement) else {
        return false;
    };
    let [comparator] = requirement.comparators.as_slice() else {
        return false;
    };
    let same_line = comparator.major == locked.major && comparator.minor == Some(locked.minor);
    match comparator.op {
        Op::Exact => {
            same_line && comparator.patch == Some(locked.patch) && comparator.pre == locked.pre
        }
        Op::Tilde => same_line && requirement.matches(locked),
        _ => false,
    }
}

const ONE_PACKAGE: &str = "the rule assumes that `cargo metadata --no-deps` lists one package, \
    the one of ./Cargo.toml; revisit it";
const NO_OPTIONAL: &str = "the rule assumes no optional dependency on an ntex crate; revisit it";
const ONE_VERSION: &str = "the rule assumes one locked version per ntex crate; revisit it";
const ONE_INTEGRATION_UTILS: &str = "the rule assumes one requirement on leptos_integration_utils, \
    a normal one that is not optional, and one locked version of it; revisit it";

/// The package that `cargo metadata --no-deps --format-version 1` lists for
/// the manifest in `root`, and `Cargo.lock` in `root`. Its area: `cargo
/// metadata` lists exactly one package, and its `manifest_path` is
/// `./Cargo.toml`. Outside it, `Err` with the one line that names the
/// assumption; where `Cargo.toml.orig` exists, the mark of a packaged copy,
/// `Err` with no line.
fn package_and_lock(root: &Path) -> Result<(Package, Lockfile), Vec<String>> {
    if root.join("Cargo.toml.orig").exists() {
        return Err(Vec::new());
    }
    let root = root.canonicalize().expect("the package directory resolves");
    let manifest = root.join("Cargo.toml");
    let output = Command::new(env!("CARGO"))
        .args(["metadata", "--no-deps", "--offline", "--format-version=1"])
        .arg("--manifest-path")
        .arg(&manifest)
        .output()
        .expect("cargo metadata runs");
    assert!(
        output.status.success(),
        "cargo metadata: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let metadata: Metadata =
        serde_json::from_slice(&output.stdout).expect("cargo metadata prints format 1");
    let Ok([package]) = <[Package; 1]>::try_from(metadata.packages) else {
        return Err(vec![ONE_PACKAGE.to_string()]);
    };
    if package.manifest_path != manifest {
        return Err(vec![ONE_PACKAGE.to_string()]);
    }
    let lock = std::fs::read_to_string(root.join("Cargo.lock")).expect("Cargo.lock is read");
    let lock: Lockfile = toml::from_str(&lock).expect("Cargo.lock is a lockfile");
    Ok((package, lock))
}

/// One line for each ntex crate ([`in_family`]) of `Cargo.lock` in `root`
/// without a normal dependency on it in the manifest, for each requirement on
/// an ntex crate that does not hold its locked line by
/// [`holds_the_locked_line`], and for each requirement on an ntex crate that
/// `Cargo.lock` lacks. Its area, within that of [`package_and_lock`]: the
/// package declares no optional dependency on an ntex crate, and `Cargo.lock`
/// holds no more than one version of any ntex crate. Outside it, the one line
/// that names the assumption.
fn unheld_ntex_crates_in(root: &Path) -> Vec<String> {
    let (package, lock) = match package_and_lock(root) {
        Ok(read) => read,
        Err(lines) => return lines,
    };
    let on_family: Vec<&Dependency> = package
        .dependencies
        .iter()
        .filter(|dependency| in_family(&dependency.name))
        .collect();
    if on_family.iter().any(|dependency| dependency.optional) {
        return vec![NO_OPTIONAL.to_string()];
    }

    let locked: Vec<&Locked> = lock
        .package
        .iter()
        .filter(|package| in_family(&package.name))
        .collect();
    if locked.iter().enumerate().any(|(at, package)| {
        locked[..at]
            .iter()
            .any(|earlier| earlier.name == package.name)
    }) {
        return vec![ONE_VERSION.to_string()];
    }

    let mut unheld = Vec::new();
    for Locked { name, version } in locked.iter().copied() {
        let parsed = Version::parse(version).expect("Cargo.lock records semver versions");
        let write = format!("write {name} = \"~{version}\"");
        let on_it = || {
            on_family
                .iter()
                .filter(|dependency| &dependency.name == name)
        };
        if !on_it().any(|dependency| dependency.kind.is_none()) {
            unheld.push(format!(
                "{name} {version}: no normal dependency on it; {write}"
            ));
        }
        for dependency in on_it() {
            if !holds_the_locked_line(&dependency.req, &parsed) {
                let kind = dependency.kind.as_deref().unwrap_or("normal");
                unheld.push(format!(
                    "{name} {version}: the {kind} requirement \"{}\" does not hold this line; \
                     {write}",
                    dependency.req
                ));
            }
        }
    }
    for dependency in on_family {
        if locked.iter().all(|locked| locked.name != dependency.name) {
            unheld.push(format!("{}: not in Cargo.lock; remove it", dependency.name));
        }
    }
    unheld
}

/// Whether `requirement` admits a crate locked at `locked` and no release
/// above a version it names: `semver::VersionReq::parse` reads it, one of its
/// comparators is `Op::LessEq` with a minor and a patch number, and the
/// requirement matches `locked`.
fn holds_within_an_inclusive_upper_bound(requirement: &str, locked: &Version) -> bool {
    let Ok(requirement) = VersionReq::parse(requirement) else {
        return false;
    };
    requirement.comparators.iter().any(|comparator| {
        comparator.op == Op::LessEq && comparator.minor.is_some() && comparator.patch.is_some()
    }) && requirement.matches(locked)
}

/// One line, naming the requirement to write, where the requirement on
/// `leptos_integration_utils` in the manifest in `root` does not hold its
/// version in `Cargo.lock` by [`holds_within_an_inclusive_upper_bound`]. Its
/// area, within that of [`package_and_lock`]: the package declares one
/// dependency on `leptos_integration_utils`, a normal one that is not
/// optional, and `Cargo.lock` holds one version of it. Outside it, the one
/// line that names the assumption.
fn unbounded_integration_utils_in(root: &Path) -> Vec<String> {
    let (package, lock) = match package_and_lock(root) {
        Ok(read) => read,
        Err(lines) => return lines,
    };
    let requirements: Vec<&Dependency> = package
        .dependencies
        .iter()
        .filter(|dependency| dependency.name == "leptos_integration_utils")
        .collect();
    let locked: Vec<&Locked> = lock
        .package
        .iter()
        .filter(|package| package.name == "leptos_integration_utils")
        .collect();
    let ([requirement], [Locked { version, .. }]) = (requirements.as_slice(), locked.as_slice())
    else {
        return vec![ONE_INTEGRATION_UTILS.to_string()];
    };
    if requirement.kind.is_some() || requirement.optional {
        return vec![ONE_INTEGRATION_UTILS.to_string()];
    }
    let parsed = Version::parse(version).expect("Cargo.lock records semver versions");
    if holds_within_an_inclusive_upper_bound(&requirement.req, &parsed) {
        return Vec::new();
    }
    vec![format!(
        "leptos_integration_utils {version}: the requirement \"{}\" is not a range with an \
         inclusive upper bound that holds this version; write leptos_integration_utils = \
         \">={version}, <={version}\"",
        requirement.req
    )]
}

/// A package directory, removed when dropped: a manifest of the package
/// `fixture` that ends with `tables`, a library source and `LOCK` as
/// `Cargo.lock`, then the `extra` files, which replace any of these with the
/// same path.
struct Fixture(PathBuf);

impl Fixture {
    fn package(tables: &str, extra: &[(&str, &str)]) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "dependency_requirements_{}_{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&path);
        let manifest = format!("[package]\nname = \"fixture\"\nversion = \"0.1.0\"\n\n{tables}");
        let files = [
            ("Cargo.toml", manifest.as_str()),
            ("src/lib.rs", ""),
            ("Cargo.lock", LOCK),
        ];
        for (name, contents) in files.iter().chain(extra) {
            let file = path.join(name);
            std::fs::create_dir_all(file.parent().expect("a file in a directory"))
                .expect("create the fixture directory");
            std::fs::write(file, contents).expect("write the fixture file");
        }
        Self(path)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const LOCK: &str = r#"version = 4

[[package]]
name = "fixture"
version = "0.1.0"

[[package]]
name = "ntex-bytes"
version = "1.9.0"
"#;

const LOCK_WITH_INTEGRATION_UTILS: &str = r#"version = 4

[[package]]
name = "fixture"
version = "0.1.0"

[[package]]
name = "leptos_integration_utils"
version = "0.8.8"
"#;

lets_expect! {
    expect(unheld_ntex_crates_in(Path::new(env!("CARGO_MANIFEST_DIR")))) as the_ntex_family {
        to is_held_to_the_locked_release_lines { equal(Vec::<String>::new()) }
    }

    expect(unbounded_integration_utils_in(Path::new(env!("CARGO_MANIFEST_DIR")))) as the_leptos_integration_utils_requirement {
        to is_a_range_with_an_inclusive_upper_bound_that_holds_the_locked_version { equal(Vec::<String>::new()) }
    }

    expect(holds_the_locked_line(requirement, &locked)) as a_requirement_on_a_crate_locked_at_1_9_1 {
        let locked = Version::new(1, 9, 1);

        when it_is_a_tilde_on_the_locked_version {
            let requirement = "~1.9.1";
            to holds_its_line { be_true }
        }
        when it_is_a_tilde_on_an_earlier_patch {
            let requirement = "~1.9.0";
            to holds_its_line { be_true }
        }
        when it_is_a_tilde_on_major_and_minor_only {
            let requirement = "~1.9";
            to holds_its_line { be_true }
        }
        when it_is_a_tilde_on_the_major_number_only {
            let requirement = "~1";
            to does_not_hold_its_line { be_false }
        }
        when it_is_a_tilde_on_a_later_patch {
            let requirement = "~1.9.2";
            to does_not_hold_its_line { be_false }
        }
        when it_is_a_tilde_on_another_line {
            let requirement = "~1.10.0";
            to does_not_hold_its_line { be_false }
        }
        when it_is_a_caret_on_the_locked_version {
            let requirement = "^1.9.1";
            to does_not_hold_its_line { be_false }
        }
        when it_is_exact_on_the_locked_version {
            let requirement = "=1.9.1";
            to holds_its_line { be_true }
        }
        when it_is_exact_on_another_patch {
            let requirement = "=1.9.0";
            to does_not_hold_its_line { be_false }
        }
        when it_is_exact_on_another_minor {
            let requirement = "=1.10.1";
            to does_not_hold_its_line { be_false }
        }
        when it_is_exact_on_another_major {
            let requirement = "=2.9.1";
            to does_not_hold_its_line { be_false }
        }
        when it_has_two_comparators {
            let requirement = "~1.9.1, <1.9.5";
            to does_not_hold_its_line { be_false }
        }
        when the_locked_version_has_build_metadata {
            let locked = Version::parse("1.9.1+build.1").unwrap();
            let requirement = "=1.9.1";
            to holds_its_line { be_true }
        }
        when the_locked_version_is_a_prerelease {
            let locked = Version::parse("1.9.1-rc.1").unwrap();

            when the_tilde_names_that_prerelease {
                let requirement = "~1.9.1-rc.1";
                to holds_its_line { be_true }
            }
            when the_tilde_names_the_release {
                let requirement = "~1.9.1";
                to does_not_hold_its_line { be_false }
            }
            when the_exact_requirement_names_the_release {
                let requirement = "=1.9.1";
                to does_not_hold_its_line { be_false }
            }
        }
    }

    expect(unheld_ntex_crates_in(&fixture.0)) as a_package_with_ntex_bytes_1_9_0_locked {
        let tables = "";
        let extra: &[(&str, &str)] = &[];
        let fixture = Fixture::package(tables, extra);

        when its_normal_requirement_holds_the_locked_line {
            let tables = "[dependencies]\nntex-bytes = \"~1.9.0\"\n";
            to reports_nothing { equal(Vec::<String>::new()) }
        }
        when it_has_no_requirement_on_it {
            to names_the_requirement_to_write {
                equal(vec![
                    "ntex-bytes 1.9.0: no normal dependency on it; write ntex-bytes = \"~1.9.0\"".to_string(),
                ])
            }
        }
        when its_only_requirement_on_it_is_a_dev_dependency {
            let tables = "[dev-dependencies]\nntex-bytes = \"~1.9.0\"\n";
            to names_the_requirement_to_write {
                equal(vec![
                    "ntex-bytes 1.9.0: no normal dependency on it; write ntex-bytes = \"~1.9.0\"".to_string(),
                ])
            }
        }
        when its_requirement_is_a_caret_one {
            let tables = "[dependencies]\nntex-bytes = \"1.9.0\"\n";
            to names_the_requirement_to_write {
                equal(vec![
                    "ntex-bytes 1.9.0: the normal requirement \"^1.9.0\" does not hold this line; write ntex-bytes = \"~1.9.0\"".to_string(),
                ])
            }
        }
        when its_dev_requirement_is_a_caret_one_beside_a_held_normal_one {
            let tables = "[dependencies]\nntex-bytes = \"~1.9.0\"\n\n[dev-dependencies]\nntex-bytes = \"1.9.0\"\n";
            to names_the_requirement_to_write {
                equal(vec![
                    "ntex-bytes 1.9.0: the dev requirement \"^1.9.0\" does not hold this line; write ntex-bytes = \"~1.9.0\"".to_string(),
                ])
            }
        }
        when its_lockfile_holds_ntex_3_12_3_instead_and_it_requires_ntex_with_a_caret {
            let tables = "[dependencies]\nntex = \"3.12.3\"\n";
            let extra: &[(&str, &str)] = &[(
                "Cargo.lock",
                "version = 4\n\n[[package]]\nname = \"fixture\"\nversion = \"0.1.0\"\n\n[[package]]\nname = \"ntex\"\nversion = \"3.12.3\"\n",
            )];
            to names_the_requirement_to_write {
                equal(vec![
                    "ntex 3.12.3: the normal requirement \"^3.12.3\" does not hold this line; write ntex = \"~3.12.3\"".to_string(),
                ])
            }
        }
        when it_requires_an_ntex_crate_the_lockfile_lacks {
            let tables = "[dependencies]\nntex-bytes = \"~1.9.0\"\nntex-gone = \"~1.0.0\"\n";
            to names_the_requirement_to_remove {
                equal(vec!["ntex-gone: not in Cargo.lock; remove it".to_string()])
            }
        }
        when it_is_one_of_two_packages_of_a_workspace {
            let tables = "[workspace]\nmembers = [\"member\"]\n";
            let extra: &[(&str, &str)] = &[
                ("member/Cargo.toml", "[package]\nname = \"member\"\nversion = \"0.1.0\"\n"),
                ("member/src/lib.rs", ""),
            ];
            to names_the_assumption {
                equal(vec![
                    "the rule assumes that `cargo metadata --no-deps` lists one package, the one of ./Cargo.toml; revisit it".to_string(),
                ])
            }
        }
        when it_is_the_only_member_of_a_virtual_workspace {
            let extra: &[(&str, &str)] = &[
                ("Cargo.toml", "[workspace]\nmembers = [\"member\"]\n"),
                ("member/Cargo.toml", "[package]\nname = \"member\"\nversion = \"0.1.0\"\n"),
                ("member/src/lib.rs", ""),
            ];
            to names_the_assumption {
                equal(vec![
                    "the rule assumes that `cargo metadata --no-deps` lists one package, the one of ./Cargo.toml; revisit it".to_string(),
                ])
            }
        }
        when its_requirement_is_optional {
            let tables = "[dependencies]\nntex-bytes = { version = \"1.9.0\", optional = true }\n";
            to names_the_assumption {
                equal(vec![
                    "the rule assumes no optional dependency on an ntex crate; revisit it".to_string(),
                ])
            }
        }
        when its_lockfile_holds_two_versions_of_it {
            let tables = "[dependencies]\nntex-bytes = \"~1.9.0\"\n";
            let extra: &[(&str, &str)] = &[(
                "Cargo.lock",
                "version = 4\n\n[[package]]\nname = \"fixture\"\nversion = \"0.1.0\"\n\n[[package]]\nname = \"ntex-bytes\"\nversion = \"1.9.0\"\n\n[[package]]\nname = \"ntex-bytes\"\nversion = \"2.0.0\"\n",
            )];
            to names_the_assumption {
                equal(vec![
                    "the rule assumes one locked version per ntex crate; revisit it".to_string(),
                ])
            }
        }
        when it_is_a_packaged_copy {
            let extra: &[(&str, &str)] = &[("Cargo.toml.orig", "")];
            to reports_nothing { equal(Vec::<String>::new()) }
        }
    }

    expect(holds_within_an_inclusive_upper_bound(requirement, &locked)) as a_requirement_on_a_crate_locked_at_0_8_8 {
        let locked = Version::new(0, 8, 8);

        when it_is_the_range_of_the_locked_and_a_later_release {
            let requirement = ">=0.8.8, <=0.8.9";
            to holds_it_within_the_bound { be_true }
        }
        when it_is_the_range_of_the_locked_release_alone {
            let requirement = ">=0.8.8, <=0.8.8";
            to holds_it_within_the_bound { be_true }
        }
        when it_is_an_inclusive_upper_bound_alone {
            let requirement = "<=0.8.9";
            to holds_it_within_the_bound { be_true }
        }
        when it_is_a_caret_on_the_locked_version {
            let requirement = "^0.8.8";
            to does_not_hold_it_within_a_bound { be_false }
        }
        when it_is_a_tilde_on_the_locked_version {
            let requirement = "~0.8.8";
            to does_not_hold_it_within_a_bound { be_false }
        }
        when it_is_exact_on_the_locked_version {
            let requirement = "=0.8.8";
            to does_not_hold_it_within_a_bound { be_false }
        }
        when it_is_a_wildcard_over_the_locked_line {
            let requirement = "0.8.*";
            to does_not_hold_it_within_a_bound { be_false }
        }
        when it_has_only_a_lower_bound {
            let requirement = ">=0.8.8";
            to does_not_hold_it_within_a_bound { be_false }
        }
        when its_upper_bound_is_exclusive {
            let requirement = ">=0.8.8, <0.8.10";
            to does_not_hold_it_within_a_bound { be_false }
        }
        when its_inclusive_upper_bound_names_major_and_minor_only {
            let requirement = ">=0.8.8, <=0.8";
            to does_not_hold_it_within_a_bound { be_false }
        }
        when the_range_lies_above_the_locked_version {
            let requirement = ">=0.8.9, <=0.8.9";
            to does_not_hold_it_within_a_bound { be_false }
        }
        when the_range_lies_below_the_locked_version {
            let requirement = "<=0.8.7";
            to does_not_hold_it_within_a_bound { be_false }
        }
    }

    expect(unbounded_integration_utils_in(&fixture.0)) as a_package_with_leptos_integration_utils_0_8_8_locked {
        let tables = "[dependencies]\nleptos_integration_utils = \">=0.8.8, <=0.8.9\"\n";
        let lock = LOCK_WITH_INTEGRATION_UTILS;
        let extra: &[(&str, &str)] = &[("Cargo.lock", lock)];
        let fixture = Fixture::package(tables, extra);

        when its_requirement_is_a_range_with_an_inclusive_upper_bound {
            to reports_nothing { equal(Vec::<String>::new()) }
        }
        when its_requirement_is_a_caret_one {
            let tables = "[dependencies]\nleptos_integration_utils = \"0.8.8\"\n";
            to names_the_requirement_to_write {
                equal(vec![
                    "leptos_integration_utils 0.8.8: the requirement \"^0.8.8\" is not a range with an inclusive upper bound that holds this version; write leptos_integration_utils = \">=0.8.8, <=0.8.8\"".to_string(),
                ])
            }

            when it_is_a_packaged_copy {
                let extra: &[(&str, &str)] = &[("Cargo.lock", lock), ("Cargo.toml.orig", "")];
                to reports_nothing { equal(Vec::<String>::new()) }
            }
        }
        when it_has_no_requirement_on_it {
            let tables = "";
            to names_the_assumption {
                equal(vec![
                    "the rule assumes one requirement on leptos_integration_utils, a normal one that is not optional, and one locked version of it; revisit it".to_string(),
                ])
            }
        }
        when its_requirement_is_optional {
            let tables = "[dependencies]\nleptos_integration_utils = { version = \">=0.8.8, <=0.8.9\", optional = true }\n";
            to names_the_assumption {
                equal(vec![
                    "the rule assumes one requirement on leptos_integration_utils, a normal one that is not optional, and one locked version of it; revisit it".to_string(),
                ])
            }
        }
        when its_only_requirement_is_a_dev_dependency {
            let tables = "[dev-dependencies]\nleptos_integration_utils = \">=0.8.8, <=0.8.9\"\n";
            to names_the_assumption {
                equal(vec![
                    "the rule assumes one requirement on leptos_integration_utils, a normal one that is not optional, and one locked version of it; revisit it".to_string(),
                ])
            }
        }
        when it_also_requires_it_as_a_dev_dependency {
            let tables = "[dependencies]\nleptos_integration_utils = \">=0.8.8, <=0.8.9\"\n\n[dev-dependencies]\nleptos_integration_utils = \">=0.8.8, <=0.8.9\"\n";
            to names_the_assumption {
                equal(vec![
                    "the rule assumes one requirement on leptos_integration_utils, a normal one that is not optional, and one locked version of it; revisit it".to_string(),
                ])
            }
        }
        when its_lockfile_lacks_it {
            let lock = LOCK;
            to names_the_assumption {
                equal(vec![
                    "the rule assumes one requirement on leptos_integration_utils, a normal one that is not optional, and one locked version of it; revisit it".to_string(),
                ])
            }
        }
        when its_lockfile_holds_two_versions_of_it {
            let lock = "version = 4\n\n[[package]]\nname = \"fixture\"\nversion = \"0.1.0\"\n\n[[package]]\nname = \"leptos_integration_utils\"\nversion = \"0.8.8\"\n\n[[package]]\nname = \"leptos_integration_utils\"\nversion = \"0.8.9\"\n";
            to names_the_assumption {
                equal(vec![
                    "the rule assumes one requirement on leptos_integration_utils, a normal one that is not optional, and one locked version of it; revisit it".to_string(),
                ])
            }
        }
        when it_is_one_of_two_packages_of_a_workspace {
            let tables = "[dependencies]\nleptos_integration_utils = \">=0.8.8, <=0.8.9\"\n\n[workspace]\nmembers = [\"member\"]\n";
            let extra: &[(&str, &str)] = &[
                ("Cargo.lock", lock),
                ("member/Cargo.toml", "[package]\nname = \"member\"\nversion = \"0.1.0\"\n"),
                ("member/src/lib.rs", ""),
            ];
            to names_the_assumption {
                equal(vec![
                    "the rule assumes that `cargo metadata --no-deps` lists one package, the one of ./Cargo.toml; revisit it".to_string(),
                ])
            }
        }
    }
}
