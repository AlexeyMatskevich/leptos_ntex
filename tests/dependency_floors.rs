//! The lower bounds of the requirements in this crate's manifest, compared
//! with the versions Cargo resolved for them.
//!
//! The check of this repository is ignored by default, because a committed
//! `Cargo.lock` may hold a dependency above its lower bound. Run it after
//! `RUSTC_BOOTSTRAP=1 cargo update -Z direct-minimal-versions` with
//! `cargo test --locked --test dependency_floors -- --ignored`.
//!
//! Cargo reads the manifest and the resolution (`cargo metadata`),
//! `serde_json` reads its output, and the `semver` crate reads versions and
//! requirements.

use lets_expect::*;
use semver::{Op, Version, VersionReq};
use serde::Deserialize;
use std::{
    cmp::Ordering,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicUsize, Ordering as AtomicOrdering},
};

/// The part of the output of `cargo metadata --format-version 1` read here.
#[derive(Deserialize)]
struct Metadata {
    packages: Vec<Package>,
    resolve: Resolve,
}

#[derive(Deserialize)]
struct Package {
    id: String,
    name: String,
    version: String,
    dependencies: Vec<Dependency>,
}

#[derive(Deserialize)]
struct Dependency {
    name: String,
    req: String,
}

#[derive(Deserialize)]
struct Resolve {
    root: Option<String>,
    nodes: Vec<Node>,
}

#[derive(Deserialize)]
struct Node {
    id: String,
    deps: Vec<NodeDependency>,
}

#[derive(Deserialize)]
struct NodeDependency {
    pkg: String,
}

/// The lower bound of `requirement`: the version of its one comparator with
/// the operator `^`, `~`, `=` or `>=`.
///
/// The check is written for requirements that `semver::VersionReq::parse`
/// reads as exactly one such comparator, naming major, minor and patch
/// without a pre-release, and any number of comparators with `<` or `<=`.
/// For any other requirement this returns `None`.
fn lower_bound(requirement: &str) -> Option<Version> {
    let requirement = VersionReq::parse(requirement).ok()?;
    let mut lower = None;
    for comparator in &requirement.comparators {
        match comparator.op {
            Op::Less | Op::LessEq => {}
            Op::Caret | Op::Tilde | Op::Exact | Op::GreaterEq if lower.is_none() => {
                if !comparator.pre.is_empty() {
                    return None;
                }
                lower = Some(Version::new(
                    comparator.major,
                    comparator.minor?,
                    comparator.patch?,
                ));
            }
            _ => return None,
        }
    }
    lower
}

const NO_PACKAGE: &str = "the check is written for a manifest with a package; revise it";

/// One line for each dependency of the package of `root`'s manifest that
/// Cargo, reading `root`'s `Cargo.lock` with all features enabled, resolved
/// to a version other than the [`lower_bound`] of its requirement; versions
/// that differ only in build metadata count as the same. Every dependency
/// table of the manifest is read, whatever its kind or target.
///
/// Outside the area of this check, one line names the assumption: for a
/// requirement without a [`lower_bound`], `the check is written for
/// requirements with one ^, ~, = or >= comparator on a MAJOR.MINOR.PATCH
/// version without pre-release and any < or <= comparators; revise it for
/// <name> = "<req>"`;
/// for a dependency that does not resolve to exactly one package of its
/// name, `the check is written for dependencies that resolve to one package
/// of their name; revise it for <name> = "<req>"`; and for a manifest
/// without a package, the one line [`NO_PACKAGE`].
fn unmet_floors_in(root: &Path) -> Vec<String> {
    let output = Command::new(env!("CARGO"))
        .args([
            "metadata",
            "--format-version=1",
            "--all-features",
            "--locked",
        ])
        .arg("--manifest-path")
        .arg(root.join("Cargo.toml"))
        .output()
        .expect("cargo metadata runs");
    assert!(
        output.status.success(),
        "cargo metadata: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let metadata: Metadata =
        serde_json::from_slice(&output.stdout).expect("cargo metadata prints format 1");
    let Some(root) = &metadata.resolve.root else {
        return vec![NO_PACKAGE.to_string()];
    };
    let package = |id: &str| {
        metadata
            .packages
            .iter()
            .find(|package| package.id == id)
            .expect("cargo metadata lists each resolved package")
    };
    let node = metadata
        .resolve
        .nodes
        .iter()
        .find(|node| &node.id == root)
        .expect("cargo metadata resolves the root package");

    let mut unmet = Vec::new();
    for Dependency { name, req } in &package(root).dependencies {
        let Some(bound) = lower_bound(req) else {
            unmet.push(format!(
                "the check is written for requirements with one ^, ~, = or >= comparator on a \
                 MAJOR.MINOR.PATCH version without pre-release and any < or <= comparators; \
                 revise it for {name} = \"{req}\""
            ));
            continue;
        };
        let resolved: Vec<&Package> = node
            .deps
            .iter()
            .map(|dependency| package(&dependency.pkg))
            .filter(|resolved| &resolved.name == name)
            .collect();
        let [resolved] = resolved.as_slice() else {
            unmet.push(format!(
                "the check is written for dependencies that resolve to one package of their \
                 name; revise it for {name} = \"{req}\""
            ));
            continue;
        };
        let version = Version::parse(&resolved.version).expect("cargo resolves semver versions");
        if version.cmp_precedence(&bound) != Ordering::Equal {
            unmet.push(format!(
                "{name} = \"{req}\" resolves to {version}, not to {bound}"
            ));
        }
    }
    unmet
}

/// Runs [`unmet_floors_in`] on this repository and fails with its lines.
#[test]
#[ignore = "a committed Cargo.lock may hold a dependency above its lower bound"]
fn each_dependency_resolves_to_its_lower_bound() {
    let unmet = unmet_floors_in(Path::new(env!("CARGO_MANIFEST_DIR")));
    assert!(unmet.is_empty(), "{}", unmet.join("\n"));
}

/// A directory, removed when dropped: `manifest` as `Cargo.toml`, a library
/// source, and for each `(directory, version)` of `members` a library
/// package named `dep` at that version in that directory. `Cargo.lock` is
/// what `cargo generate-lockfile --offline` writes for it.
struct Fixture(PathBuf);

impl Fixture {
    /// A fixture whose manifest is the one of the package `fixture`, ending
    /// with `tables`.
    fn package(tables: &str, members: &[(&str, &str)]) -> Self {
        Self::new(
            &format!(
                "[package]\nname = \"fixture\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n{tables}"
            ),
            members,
        )
    }

    fn new(manifest: &str, members: &[(&str, &str)]) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "dependency_floors_{}_{}",
            std::process::id(),
            NEXT.fetch_add(1, AtomicOrdering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&path);
        let write = |name: &str, contents: &str| {
            let file = path.join(name);
            std::fs::create_dir_all(file.parent().expect("a file in a directory"))
                .expect("create the fixture directory");
            std::fs::write(file, contents).expect("write the fixture file");
        };
        write("Cargo.toml", manifest);
        write("src/lib.rs", "");
        for (directory, version) in members {
            write(
                &format!("{directory}/Cargo.toml"),
                &format!(
                    "[package]\nname = \"dep\"\nversion = \"{version}\"\nedition = \"2021\"\n"
                ),
            );
            write(&format!("{directory}/src/lib.rs"), "");
        }
        let generated = Command::new(env!("CARGO"))
            .args(["generate-lockfile", "--offline"])
            .current_dir(&path)
            .output()
            .expect("cargo generate-lockfile runs");
        assert!(
            generated.status.success(),
            "cargo generate-lockfile: {}",
            String::from_utf8_lossy(&generated.stderr)
        );
        Self(path)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

lets_expect! {
    expect(unmet_floors_in(&fixture.0)) as a_package_with_a_path_dependency_on_dep {
        let table = "[dependencies]";
        let requirement = "1.2.3";
        let options = "";
        let tables = [
            table,
            "\ndep = { path = \"dep\", version = \"",
            requirement,
            "\"",
            options,
            " }\n",
        ]
        .concat();
        let version = "1.2.3";
        let members = [("dep", version)];
        let fixture = Fixture::package(&tables, &members);

        when its_requirement_is_a_caret_one {
            when dep_resolves_to_the_lower_bound {
                to reports_nothing { equal(Vec::<String>::new()) }
            }
            when dep_resolves_above_the_lower_bound {
                let version = "1.2.5";
                to names_the_requirement {
                    equal(vec!["dep = \"^1.2.3\" resolves to 1.2.5, not to 1.2.3".to_string()])
                }
            }
            when dep_resolves_to_the_lower_bound_with_build_metadata {
                let version = "1.2.3+build.1";
                to reports_nothing { equal(Vec::<String>::new()) }
            }
        }
        when its_requirement_is_a_tilde_one {
            let requirement = "~1.2.3";

            when dep_resolves_to_the_lower_bound {
                to reports_nothing { equal(Vec::<String>::new()) }
            }
            when dep_resolves_above_the_lower_bound {
                let version = "1.2.5";
                to names_the_requirement {
                    equal(vec!["dep = \"~1.2.3\" resolves to 1.2.5, not to 1.2.3".to_string()])
                }
            }
        }
        when its_requirement_is_an_exact_one {
            let requirement = "=1.2.3";
            to reports_nothing { equal(Vec::<String>::new()) }
        }
        when its_requirement_is_a_range_up_to_an_inclusive_bound {
            let requirement = ">=1.2.3, <=1.2.5";

            when dep_resolves_to_the_lower_bound {
                to reports_nothing { equal(Vec::<String>::new()) }
            }
            when dep_resolves_to_the_upper_bound {
                let version = "1.2.5";
                to names_the_requirement {
                    equal(vec!["dep = \">=1.2.3, <=1.2.5\" resolves to 1.2.5, not to 1.2.3".to_string()])
                }
            }
        }
        when its_requirement_is_a_range_up_to_an_exclusive_bound_and_dep_resolves_inside_it {
            let requirement = ">=1.2.3, <1.3.0";
            let version = "1.2.4";
            to names_the_requirement {
                equal(vec!["dep = \">=1.2.3, <1.3.0\" resolves to 1.2.4, not to 1.2.3".to_string()])
            }
        }

        when dep_resolves_above_the_lower_bound_of_a_dependency_outside_the_normal_table {
            let version = "1.2.5";

            when it_is_a_dev_dependency {
                let table = "[dev-dependencies]";
                to names_the_requirement {
                    equal(vec!["dep = \"^1.2.3\" resolves to 1.2.5, not to 1.2.3".to_string()])
                }
            }
            when it_is_a_build_dependency {
                let table = "[build-dependencies]";
                to names_the_requirement {
                    equal(vec!["dep = \"^1.2.3\" resolves to 1.2.5, not to 1.2.3".to_string()])
                }
            }
            when it_is_in_a_table_for_a_target_that_never_matches {
                let table = "[target.'cfg(any())'.dependencies]";
                to names_the_requirement {
                    equal(vec!["dep = \"^1.2.3\" resolves to 1.2.5, not to 1.2.3".to_string()])
                }
            }
        }
        when dep_is_optional_and_resolves_above_the_lower_bound {
            let options = ", optional = true";
            let version = "1.2.5";
            to names_the_requirement {
                equal(vec!["dep = \"^1.2.3\" resolves to 1.2.5, not to 1.2.3".to_string()])
            }
        }

        when its_requirement_is_outside_the_forms_the_check_reads {
            when it_names_no_patch {
                let requirement = "1.2";
                to names_the_assumption {
                    equal(vec!["the check is written for requirements with one ^, ~, = or >= comparator on a MAJOR.MINOR.PATCH version without pre-release and any < or <= comparators; revise it for dep = \"^1.2\"".to_string()])
                }
            }
            when it_is_a_wildcard {
                let requirement = "1.*";
                to names_the_assumption {
                    equal(vec!["the check is written for requirements with one ^, ~, = or >= comparator on a MAJOR.MINOR.PATCH version without pre-release and any < or <= comparators; revise it for dep = \"1.*\"".to_string()])
                }
            }
            when it_is_any_version {
                let requirement = "*";
                to names_the_assumption {
                    equal(vec!["the check is written for requirements with one ^, ~, = or >= comparator on a MAJOR.MINOR.PATCH version without pre-release and any < or <= comparators; revise it for dep = \"*\"".to_string()])
                }
            }
            when its_lower_bound_is_exclusive {
                let requirement = ">1.2.3";
                let version = "1.2.5";
                to names_the_assumption {
                    equal(vec!["the check is written for requirements with one ^, ~, = or >= comparator on a MAJOR.MINOR.PATCH version without pre-release and any < or <= comparators; revise it for dep = \">1.2.3\"".to_string()])
                }
            }
            when it_has_only_an_upper_bound {
                let requirement = "<2.0.0";
                to names_the_assumption {
                    equal(vec!["the check is written for requirements with one ^, ~, = or >= comparator on a MAJOR.MINOR.PATCH version without pre-release and any < or <= comparators; revise it for dep = \"<2.0.0\"".to_string()])
                }
            }
            when it_has_two_lower_bounds {
                let requirement = ">=1.2.3, >=1.2.2";
                to names_the_assumption {
                    equal(vec!["the check is written for requirements with one ^, ~, = or >= comparator on a MAJOR.MINOR.PATCH version without pre-release and any < or <= comparators; revise it for dep = \">=1.2.3, >=1.2.2\"".to_string()])
                }
            }
            when it_names_a_prerelease {
                let requirement = "1.2.3-rc.1";
                let version = "1.2.3-rc.1";
                to names_the_assumption {
                    equal(vec!["the check is written for requirements with one ^, ~, = or >= comparator on a MAJOR.MINOR.PATCH version without pre-release and any < or <= comparators; revise it for dep = \"^1.2.3-rc.1\"".to_string()])
                }
            }
        }
    }

    expect(unmet_floors_in(&fixture.0)) as a_package_with_two_dependencies_on_dep {
        let members = [("dep", "1.2.5")];
        let fixture = Fixture::package(tables, &members);

        when the_dev_dependency_has_the_resolved_version_as_its_lower_bound {
            let tables = "[dependencies]\ndep = { path = \"dep\", version = \"1.2.3\" }\n\n\
                          [dev-dependencies]\ndep = { path = \"dep\", version = \"1.2.5\" }\n";
            to names_only_the_lower_requirement {
                equal(vec!["dep = \"^1.2.3\" resolves to 1.2.5, not to 1.2.3".to_string()])
            }
        }
        when they_resolve_to_two_packages_named_dep {
            let tables = "[dependencies]\none = { package = \"dep\", path = \"one\", version = \"1.0.0\" }\n\
                          two = { package = \"dep\", path = \"two\", version = \"2.0.0\" }\n";
            let members = [("one", "1.0.0"), ("two", "2.0.0")];
            to names_the_assumption_for_each {
                equal(vec![
                    "the check is written for dependencies that resolve to one package of their name; revise it for dep = \"^1.0.0\"".to_string(),
                    "the check is written for dependencies that resolve to one package of their name; revise it for dep = \"^2.0.0\"".to_string(),
                ])
            }
        }
    }

    expect(unmet_floors_in(&fixture.0)) as a_virtual_workspace {
        let fixture = Fixture::new("[workspace]\nmembers = [\"dep\"]\nresolver = \"2\"\n", &[("dep", "1.2.3")]);
        to names_the_assumption { equal(vec!["the check is written for a manifest with a package; revise it".to_string()]) }
    }
}
