//! The packages Cargo resolves for builds of this crate, compared with the
//! packages in `Cargo.lock`.
//!
//! With `--locked`, `cargo metadata` resolves a feature of a dependency that
//! adds an optional dependency, such as `ntex/tokio`, to packages that
//! `Cargo.lock` need not record (the spec
//! `a_package_whose_dependency_has_an_optional_dependency` below). The check
//! of this repository resolves the full dependency graph, which may download
//! packages, so it is ignored by default. Run it with the runtime feature
//! to check in the environment variable `RUNTIME_FEATURE`:
//! `RUNTIME_FEATURE=ntex/tokio cargo test --locked --test locked_packages -- --ignored`.
//!
//! Cargo reads the manifest and resolves it (`cargo metadata`), `serde_json`
//! reads its output, and the `toml` crate reads `Cargo.lock`.

use lets_expect::*;
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};

/// The part of the output of `cargo metadata --format-version 1` read here.
#[derive(Deserialize)]
struct Metadata {
    packages: Vec<Package>,
    resolve: Option<Resolve>,
}

/// A package as `cargo metadata` lists it and as `Cargo.lock` records it.
#[derive(Deserialize)]
struct Package {
    #[serde(default)]
    id: String,
    name: String,
    version: String,
    source: Option<String>,
    #[serde(default)]
    features: BTreeMap<String, Vec<String>>,
}

#[derive(Deserialize)]
struct Resolve {
    nodes: Vec<Node>,
}

#[derive(Deserialize)]
struct Node {
    id: String,
}

/// The part of `Cargo.lock` read here.
#[derive(Deserialize)]
struct Lockfile {
    package: Vec<Package>,
}

/// The output of `cargo metadata --format-version 1` with `arguments` for
/// the manifest in `root`.
fn metadata(root: &Path, arguments: &[&str]) -> Metadata {
    let output = Command::new(env!("CARGO"))
        .args(["metadata", "--format-version=1"])
        .args(arguments)
        .arg("--manifest-path")
        .arg(root.join("Cargo.toml"))
        .output()
        .expect("cargo metadata runs");
    assert!(
        output.status.success(),
        "cargo metadata: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).expect("cargo metadata prints format 1")
}

/// The [`unlocked_packages`] of the resolution that Cargo, reading the
/// manifest and `Cargo.lock` in `root` with `--locked` and the feature
/// arguments `features`, makes for any target, and of that `Cargo.lock`.
fn unlocked_packages_in(root: &Path, features: &[&str]) -> Vec<String> {
    let metadata = metadata(root, &[&["--locked"][..], features].concat());
    let lock = std::fs::read_to_string(root.join("Cargo.lock")).expect("Cargo.lock is read");
    let lock: Lockfile = toml::from_str(&lock).expect("Cargo.lock is a lockfile");
    unlocked_packages(metadata, &lock)
}

/// One line, in sorted order, for each package that `metadata` resolves and
/// that `lock` does not record with the same name, version and source.
///
/// The check is written for packages whose source `cargo metadata` prints
/// as none, for a path, or as `registry+<url>`, which `Cargo.lock` records
/// in the same form. For a resolved package with any other source, one line
/// names the assumption: `the check is written for packages from paths and
/// registries; revise it for <name> <version> from <source>`.
fn unlocked_packages(metadata: Metadata, lock: &Lockfile) -> Vec<String> {
    let mut unlocked = Vec::new();
    let resolve = metadata
        .resolve
        .expect("cargo metadata resolves without --no-deps");
    for node in &resolve.nodes {
        let package = metadata
            .packages
            .iter()
            .find(|package| package.id == node.id)
            .expect("cargo metadata lists each resolved package");
        if let Some(source) = &package.source
            && !source.starts_with("registry+")
        {
            unlocked.push(format!(
                "the check is written for packages from paths and registries; revise it for \
                 {} {} from {source}",
                package.name, package.version
            ));
            continue;
        }
        let recorded = lock.package.iter().any(|locked| {
            locked.name == package.name
                && locked.version == package.version
                && locked.source == package.source
        });
        if !recorded {
            let Package {
                name,
                version,
                source,
                ..
            } = package;
            unlocked.push(match source {
                Some(source) => format!("{name} {version} from {source} is not in Cargo.lock"),
                None => format!("{name} {version} is not in Cargo.lock"),
            });
        }
    }
    unlocked.sort();
    unlocked
}

/// Runs [`unlocked_packages_in`] on this repository with
/// `--no-default-features` and each subset of the features that its
/// manifest declares, other than `default`, each without and with the
/// feature that the environment variable `RUNTIME_FEATURE` names, and fails
/// with the lines of each. It panics when `RUNTIME_FEATURE` is unset or
/// empty.
#[test]
#[ignore = "resolving the full dependency graph may download packages"]
fn each_feature_set_with_and_without_the_runtime_feature_resolves_to_packages_in_the_lockfile() {
    let runtime = std::env::var("RUNTIME_FEATURE")
        .ok()
        .filter(|runtime| !runtime.is_empty())
        .expect(
            "RUNTIME_FEATURE names the runtime feature that the check adds to each feature set",
        );
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let manifest = metadata(root, &["--no-deps", "--offline"]);
    let [package] = manifest.packages.as_slice() else {
        panic!("the check is written for a manifest of one package; revise it");
    };
    let own: Vec<&str> = package
        .features
        .keys()
        .map(String::as_str)
        .filter(|feature| *feature != "default")
        .collect();
    let mut unlocked = Vec::new();
    for subset in 0..1usize << own.len() {
        for runtime in [None, Some(runtime.as_str())] {
            let features: Vec<&str> = own
                .iter()
                .enumerate()
                .filter(|(at, _)| (subset >> at) & 1 == 1)
                .map(|(_, feature)| *feature)
                .chain(runtime)
                .collect();
            let features = features.join(",");
            let mut arguments = vec!["--no-default-features"];
            if !features.is_empty() {
                arguments.extend(["--features", &features]);
            }
            for line in unlocked_packages_in(root, &arguments) {
                unlocked.push(format!("with `{}`: {line}", arguments.join(" ")));
            }
        }
    }
    assert!(unlocked.is_empty(), "{}", unlocked.join("\n"));
}

/// The source of a package from crates.io, as the `Cargo.lock` of this
/// repository records it.
const CRATES_IO: &str = "registry+https://github.com/rust-lang/crates.io-index";

/// The output of `cargo metadata` that resolves one package, `name` at
/// `version` from `source`, or from a path for `None`.
fn resolving(name: &str, version: &str, source: Option<&str>) -> Metadata {
    let id = format!(
        "{}#{name}@{version}",
        source.unwrap_or("path+file:///fixture")
    );
    serde_json::from_value(serde_json::json!({
        "packages": [{ "id": id, "name": name, "version": version, "source": source, "features": {} }],
        "resolve": { "nodes": [{ "id": id }] },
    }))
    .expect("the output of cargo metadata")
}

/// The `Cargo.lock` that records one package, `name` at `version` from
/// `source`, or from a path for `None`.
fn locking(name: &str, version: &str, source: Option<&str>) -> Lockfile {
    let source = source
        .map(|source| format!("source = \"{source}\"\n"))
        .unwrap_or_default();
    toml::from_str(&format!(
        "version = 4\n\n[[package]]\nname = \"{name}\"\nversion = \"{version}\"\n{source}"
    ))
    .expect("a Cargo.lock")
}

/// A package directory, removed when dropped: the package `fixture` with
/// the manifest that ends with `tables` and a path dependency on `dep`,
/// whose feature `with-extra` adds its optional path dependency on `extra`.
/// `Cargo.lock` is what `cargo generate-lockfile --offline` writes for it.
struct Fixture(PathBuf);

impl Fixture {
    fn package(tables: &str) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "locked_packages_{}_{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&path);
        let files = [
            (
                "Cargo.toml",
                format!(
                    "[package]\nname = \"fixture\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
                     [dependencies]\ndep = {{ path = \"dep\" }}\n\n{tables}"
                ),
            ),
            ("src/lib.rs", String::new()),
            (
                "dep/Cargo.toml",
                "[package]\nname = \"dep\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
                 [dependencies]\nextra = { path = \"../extra\", optional = true }\n\n\
                 [features]\nwith-extra = [\"dep:extra\"]\n"
                    .to_string(),
            ),
            ("dep/src/lib.rs", String::new()),
            (
                "extra/Cargo.toml",
                "[package]\nname = \"extra\"\nversion = \"0.2.0\"\nedition = \"2021\"\n"
                    .to_string(),
            ),
            ("extra/src/lib.rs", String::new()),
        ];
        for (name, contents) in files {
            let file = path.join(name);
            std::fs::create_dir_all(file.parent().expect("a file in a directory"))
                .expect("create the fixture directory");
            std::fs::write(file, contents).expect("write the fixture file");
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
    expect(unlocked_packages(resolving(name, version, source), &locking(locked_name, locked_version, locked_source))) as a_resolved_package_from_a_registry {
        let name = "wasi";
        let version = "0.11.1";
        let source = Some(CRATES_IO);
        let locked_name = name;
        let locked_version = version;
        let locked_source = source;

        to is_not_reported_when_the_lock_records_it { equal(Vec::<String>::new()) }

        when the_lock_records_another_version_of_it {
            let locked_version = "0.11.0";
            to is_reported_as_missing {
                equal(vec![format!("wasi 0.11.1 from {CRATES_IO} is not in Cargo.lock")])
            }
        }
        when the_lock_records_it_from_another_registry {
            let locked_source = Some("registry+https://example.com/index");
            to is_reported_as_missing {
                equal(vec![format!("wasi 0.11.1 from {CRATES_IO} is not in Cargo.lock")])
            }
        }
        when the_lock_records_no_package_of_its_name {
            let locked_name = "wasip2";
            to is_reported_as_missing {
                equal(vec![format!("wasi 0.11.1 from {CRATES_IO} is not in Cargo.lock")])
            }
        }

        when it_comes_from_a_path_instead {
            let source = None;

            to is_not_reported_when_the_lock_records_it { equal(Vec::<String>::new()) }

            when the_lock_records_another_version_of_it {
                let locked_version = "0.11.0";
                to is_reported_as_missing { equal(vec!["wasi 0.11.1 is not in Cargo.lock".to_string()]) }
            }
        }
        when it_comes_from_a_git_repository_instead {
            let source = Some("git+https://github.com/example/wasi?branch=main#0123456789abcdef0123456789abcdef01234567");
            to names_the_assumption_of_the_check_also_when_the_lock_records_it {
                equal(vec![
                    "the check is written for packages from paths and registries; revise it for \
                     wasi 0.11.1 from git+https://github.com/example/wasi?branch=main#0123456789abcdef0123456789abcdef01234567"
                        .to_string(),
                ])
            }
        }
    }

    expect(unlocked_packages_in(&fixture.0, &features)) as a_package_whose_dependency_has_an_optional_dependency {
        let tables = "";
        let fixture = Fixture::package(tables);
        let features: Vec<&str> = Vec::new();

        when it_is_built_without_features {
            to reports_nothing { equal(Vec::<String>::new()) }
        }
        when it_is_built_with_a_feature_of_its_own_that_enables_the_feature_of_the_dependency {
            let tables = "[features]\nextra = [\"dep/with-extra\"]\n";
            let features = vec!["--features", "extra"];
            to reports_nothing { equal(Vec::<String>::new()) }
        }
        when it_is_built_with_the_feature_of_the_dependency_that_adds_the_optional_one {
            let features = vec!["--features", "dep/with-extra"];

            when no_table_of_the_manifest_enables_that_feature {
                to names_the_added_package {
                    equal(vec!["extra 0.2.0 is not in Cargo.lock".to_string()])
                }
            }
            when a_dev_dependency_for_a_target_that_never_matches_enables_it {
                let tables = "[target.'cfg(any())'.dev-dependencies]\n\
                              dep = { path = \"dep\", features = [\"with-extra\"] }\n";
                to reports_nothing { equal(Vec::<String>::new()) }
            }
        }
    }
}
