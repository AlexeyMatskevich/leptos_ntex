//! The releases of the ntex crates ([`in_family`]) in `Cargo.lock` and of
//! `leptos_integration_utils` that are newer than every release the
//! requirement on them in `Cargo.toml` admits.
//!
//! The report reads the crates.io index over the network, so it is ignored by
//! default. Run it with
//! `cargo test --locked --test newer_releases -- --ignored --nocapture`.
//! It prints a table of the releases [`newer_releases`] finds, with the
//! `rust-version` each one declares and the outcome of its review that
//! `ci/reviewed-releases.txt` records ([`reviews_of`]). It fails while a
//! release has no outcome or [`reviews_of`] rejects the list. It does not
//! build this crate with any of the releases.
//!
//! The report is written for one area: crate names of four or more
//! characters ([`index_url`]), index files in the shape crates.io writes and
//! requirements whose newest admitted release is 0.1.0 or later
//! ([`newer_releases`]), and one normal requirement in `Cargo.toml` on each
//! crate it reads. Outside it the report fails with a message that says what
//! to revise.
//!
//! Cargo reads the manifest (`cargo metadata`), the `toml` crate reads
//! `Cargo.lock`, `curl` fetches the index files, `serde_json` reads their
//! entries, and the `semver` crate reads versions and requirements.

mod support;

use leptos_ntex_unofficial as adapter;

use lets_expect::*;
use semver::{Op, Version, VersionReq};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Write,
    path::Path,
    process::Command,
};
use support::ntex_family::in_family;

/// One line of a crate's file in the crates.io index, as far as it is read here.
#[derive(Deserialize)]
struct IndexEntry {
    vers: String,
    yanked: bool,
    rust_version: Option<String>,
}

#[derive(Debug, PartialEq)]
struct Release {
    version: Version,
    rust_version: Option<String>,
}

/// The address of the file of `name` in the crates.io sparse index. The rule
/// here is the one for names of four or more characters, which every name
/// this file reads has.
fn index_url(name: &str) -> String {
    assert!(
        name.len() >= 4,
        "the index address is written for names of four or more characters; revise it for `{name}`"
    );
    let name = name.to_ascii_lowercase();
    format!(
        "https://index.crates.io/{}/{}/{name}",
        &name[..2],
        &name[2..4]
    )
}

/// The newest release of each compatibility line among the releases in
/// `index` that are newer than the newest release `requirement` matches,
/// oldest line first. Among releases from 0.1.0 on, a compatibility line is
/// what a caret requirement admits: the releases of one major version from
/// 1.0.0 on, of one `0.y` below it. `index` is the text of the crate's file
/// in the crates.io index, one JSON entry per line, in any order; yanked
/// releases and pre-releases are left out. `Err` names a line that is not a
/// JSON object with a `vers` that is a semver version and a boolean
/// `yanked`, a requirement that matches no release, or a requirement whose
/// newest admitted release is below 0.1.0.
fn newer_releases(index: &str, requirement: &VersionReq) -> Result<Vec<Release>, String> {
    let mut releases = Vec::new();
    for line in index.lines() {
        let unread = || format!("the report does not read the index entry `{line}`; revise it");
        let entry: IndexEntry = serde_json::from_str(line).map_err(|_| unread())?;
        let version = Version::parse(&entry.vers).map_err(|_| unread())?;
        if !entry.yanked && version.pre.is_empty() {
            releases.push(Release {
                version,
                rust_version: entry.rust_version,
            });
        }
    }
    let newest_admitted = releases
        .iter()
        .map(|release| &release.version)
        .filter(|version| requirement.matches(version))
        .max()
        .cloned()
        .ok_or_else(|| {
            format!("no release in the index matches `{requirement}`; revise the report")
        })?;
    if newest_admitted < Version::new(0, 1, 0) {
        return Err(format!(
            "the report is written for requirements whose newest admitted release is 0.1.0 or \
             later; `{requirement}` admits {newest_admitted}; revise it"
        ));
    }
    let mut newest = BTreeMap::<(u64, u64), Release>::new();
    for release in releases {
        let line = match release.version.major {
            0 => (0, release.version.minor),
            major => (major, 0),
        };
        let newer_in_line = newest
            .get(&line)
            .is_none_or(|known| release.version > known.version);
        if release.version > newest_admitted && newer_in_line {
            newest.insert(line, release);
        }
    }
    Ok(newest.into_values().collect())
}

/// One entry of `ci/reviewed-releases.txt`.
struct Entry<'a> {
    line: &'a str,
    name: &'a str,
    requirement: VersionReq,
    outcome: String,
}

/// The outcome that `reviewed`, the text of `ci/reviewed-releases.txt`,
/// records for each release in `reported`, in the same order, and `None` for
/// a release that no entry covers.
///
/// Each line that is not blank and does not start with `#` is an entry
/// `<crate> =<version> <outcome>`: `=<version>` is a semver requirement with
/// one `=` comparator and a minor number, so `=1.3` covers every 1.3.z
/// release and `=0.8.10` one release, and the outcome is not empty. Each
/// entry covers a release in `reported`, and no release in `reported` is
/// covered by two entries. `Err` names the first line of another form, else
/// the first release in `reported` that two entries cover, else the first
/// entry that covers no release in `reported`.
///
/// The report passes the releases [`newer_releases`] finds for the
/// requirements in `Cargo.toml`, so an entry stands only while a release it
/// covers is among them. Beyond that, this function does not read the
/// outcome. Its author writes it to hold for each release the entry covers:
/// a fact measured on one release names that release, as in `=1.10.0`;
/// nothing checks that rule.
fn reviews_of(reviewed: &str, reported: &[(&str, Version)]) -> Result<Vec<Option<String>>, String> {
    let mut entries = Vec::new();
    for line in reviewed.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut words = line.split_whitespace();
        let (name, requirement) = (words.next(), words.next().map(VersionReq::parse));
        let outcome = words.collect::<Vec<_>>().join(" ");
        let (Some(name), Some(Ok(requirement))) = (name, requirement) else {
            return Err(another_form(line));
        };
        let [comparator] = requirement.comparators.as_slice() else {
            return Err(another_form(line));
        };
        if comparator.op != Op::Exact || comparator.minor.is_none() || outcome.is_empty() {
            return Err(another_form(line));
        }
        entries.push(Entry {
            line,
            name,
            requirement,
            outcome,
        });
    }
    let mut covers = vec![false; entries.len()];
    let mut outcomes = Vec::new();
    for (name, version) in reported {
        let mut covering = entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| entry.name == *name && entry.requirement.matches(version));
        outcomes.push(match (covering.next(), covering.next()) {
            (Some(_), Some(_)) => {
                return Err(format!(
                    "ci/reviewed-releases.txt: two entries cover {name} ={version}; revise them"
                ));
            }
            (Some((index, entry)), None) => {
                covers[index] = true;
                Some(entry.outcome.clone())
            }
            (None, _) => None,
        });
    }
    if let Some(index) = covers.iter().position(|covers| !covers) {
        return Err(format!(
            "ci/reviewed-releases.txt: `{}` covers no release the report lists; remove or revise it",
            entries[index].line
        ));
    }
    Ok(outcomes)
}

fn another_form(entry: &str) -> String {
    format!(
        "ci/reviewed-releases.txt: `{entry}` is not `<crate> =<version> <outcome>` with a minor \
         number in the version; revise the entry"
    )
}

#[derive(Deserialize)]
struct Metadata {
    packages: Vec<Package>,
}

#[derive(Deserialize)]
struct Package {
    name: String,
    dependencies: Vec<Dependency>,
}

#[derive(Deserialize)]
struct Dependency {
    name: String,
    req: String,
    kind: Option<String>,
}

#[derive(Deserialize)]
struct Lockfile {
    package: Vec<Locked>,
}

#[derive(Deserialize)]
struct Locked {
    name: String,
}

fn fetch(url: &str) -> String {
    let output = Command::new("curl")
        .args(["--fail", "--silent", "--show-error", "--retry", "3", url])
        .output()
        .expect("curl runs");
    assert!(
        output.status.success(),
        "curl {url}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("the index file is UTF-8")
}

#[test]
#[ignore = "reads the crates.io index over the network"]
fn each_newer_release_is_reviewed() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let lock = std::fs::read_to_string(root.join("Cargo.lock")).expect("Cargo.lock is read");
    let lock: Lockfile = toml::from_str(&lock).expect("Cargo.lock is a lockfile");
    let names: BTreeSet<String> = lock
        .package
        .into_iter()
        .map(|package| package.name)
        .filter(|name| in_family(name))
        .chain(["leptos_integration_utils".to_string()])
        .collect();
    let output = Command::new(env!("CARGO"))
        .args(["metadata", "--no-deps", "--offline", "--format-version=1"])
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
    let package = metadata
        .packages
        .iter()
        .find(|package| package.name == env!("CARGO_PKG_NAME"))
        .expect("cargo metadata lists this package");
    let reviewed = std::fs::read_to_string(root.join("ci/reviewed-releases.txt"))
        .expect("ci/reviewed-releases.txt is read");

    let mut rows = Vec::new();
    for name in &names {
        let requirements: Vec<&str> = package
            .dependencies
            .iter()
            .filter(|dependency| &dependency.name == name && dependency.kind.is_none())
            .map(|dependency| dependency.req.as_str())
            .collect();
        let [requirement] = requirements.as_slice() else {
            panic!("the report assumes one normal requirement on {name} in Cargo.toml; revise it")
        };
        let requirement = VersionReq::parse(requirement).expect("Cargo prints semver requirements");
        let releases = newer_releases(&fetch(&index_url(name)), &requirement)
            .unwrap_or_else(|error| panic!("{name}: {error}"));
        if releases.is_empty() {
            rows.push((name.as_str(), requirement.clone(), None));
        }
        for release in releases {
            rows.push((name.as_str(), requirement.clone(), Some(release)));
        }
    }
    let reported: Vec<(&str, Version)> = rows
        .iter()
        .filter_map(|(name, _, release)| Some((*name, release.as_ref()?.version.clone())))
        .collect();
    let reviews = reviews_of(&reviewed, &reported);

    let mut table = String::from(
        "| crate | requirement | newer release | rust-version | review |\n|---|---|---|---|---|\n",
    );
    let mut index = 0;
    for (name, requirement, release) in &rows {
        let Some(release) = release else {
            table += &format!("| {name} | `{requirement}` | none | | |\n");
            continue;
        };
        let review = match &reviews {
            Ok(outcomes) => outcomes[index].as_deref().unwrap_or("**not reviewed**"),
            Err(_) => "",
        };
        index += 1;
        table += &format!(
            "| {name} | `{requirement}` | {} | {} | {review} |\n",
            release.version,
            release.rust_version.as_deref().unwrap_or("not declared"),
        );
    }
    if let Err(error) = &reviews {
        table += &format!("\n{error}\n");
    }
    println!("{table}");
    if let Some(summary) = std::env::var_os("GITHUB_STEP_SUMMARY") {
        let mut summary = std::fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(summary)
            .expect("the step summary opens");
        writeln!(
            summary,
            "## Releases newer than the requirements\n\n{table}"
        )
        .expect("the step summary is written");
    }
    let outcomes = reviews.unwrap_or_else(|error| panic!("{error}"));
    let unreviewed: Vec<String> = reported
        .iter()
        .zip(&outcomes)
        .filter(|(_, outcome)| outcome.is_none())
        .map(|((name, version), _)| format!("{name} {version}"))
        .collect();
    assert!(
        unreviewed.is_empty(),
        "not in ci/reviewed-releases.txt: {}. Raise the requirement, or add an entry for the \
         line or the release with the outcome of its review.",
        unreviewed.join(", ")
    );
}

/// The text of an index file with one entry per `(vers, yanked, rust_version)`,
/// in the shape crates.io writes, with the dependency lists left empty.
fn index(entries: &[(&str, bool, Option<&str>)]) -> String {
    entries
        .iter()
        .map(|(vers, yanked, rust_version)| {
            let rust_version = rust_version
                .map(|rust_version| format!(",\"rust_version\":\"{rust_version}\""))
                .unwrap_or_default();
            format!(
                "{{\"name\":\"dep\",\"vers\":\"{vers}\",\"deps\":[],\"cksum\":\"fd93f4fd62ee9845cc50b0925272bccce6fd18e8168c4ad8a4f50eef9a93f747\",\
                 \"features\":{{}},\"yanked\":{yanked}{rust_version},\"pubtime\":\"2026-10-01T08:58:07Z\"}}\n"
            )
        })
        .collect()
}

fn release(version: &str, rust_version: Option<&str>) -> Release {
    Release {
        version: Version::parse(version).unwrap(),
        rust_version: rust_version.map(str::to_string),
    }
}

/// The reported releases, one per `(crate, version)`.
fn reported(releases: &[(&'static str, &str)]) -> Vec<(&'static str, Version)> {
    releases
        .iter()
        .map(|(name, version)| (*name, Version::parse(version).unwrap()))
        .collect()
}

lets_expect! {
    expect(newer_releases(&index(&entries), &VersionReq::parse(requirement).unwrap())) as the_releases_of_a_crate_held_to_a_tilde_requirement {
        let requirement = "~1.2.0";
        let published = vec![("1.1.0", false, None), ("1.2.0", false, Some("1.88")), ("1.2.1", false, Some("1.88"))];
        let newer: Vec<(&str, bool, Option<&str>)> = vec![];
        let entries = [published, newer].concat();

        when no_release_is_newer_than_the_requirement_admits {
            to reports_nothing { equal(Ok(vec![])) }
        }
        when a_release_of_the_next_minor_version_is_published {
            let newer = vec![("1.3.0", false, Some("1.88"))];
            to reports_it_with_its_rust_version { equal(Ok(vec![release("1.3.0", Some("1.88"))])) }

            when it_declares_no_rust_version {
                let newer = vec![("1.3.0", false, None)];
                to reports_it_without_one { equal(Ok(vec![release("1.3.0", None)])) }
            }
        }
        when two_newer_releases_of_the_same_major_version_are_published {
            let newer = vec![("1.3.0", false, Some("1.88")), ("1.4.0", false, Some("1.90"))];
            to reports_the_newest_one { equal(Ok(vec![release("1.4.0", Some("1.90"))])) }
        }
        when newer_releases_of_the_next_major_version_are_published_as_well {
            let newer = vec![("1.3.0", false, Some("1.88")), ("2.0.0", false, Some("1.95")), ("2.1.0", false, Some("1.97"))];
            to reports_the_newest_release_of_each_major_version {
                equal(Ok(vec![release("1.3.0", Some("1.88")), release("2.1.0", Some("1.97"))]))
            }
        }
        when the_index_lists_the_newer_releases_before_the_older_ones {
            let newer = vec![("1.4.0", false, None), ("1.3.0", false, None)];
            let entries = [newer, published].concat();
            to reports_the_newest_one { equal(Ok(vec![release("1.4.0", None)])) }
        }
        when the_index_lists_the_newest_admitted_release_before_an_older_one {
            let published = vec![("1.2.1", false, None), ("1.2.0", false, None)];
            to reports_nothing { equal(Ok(vec![])) }
        }
        when the_newer_release_is_a_pre_release {
            let newer = vec![("2.0.0-beta.15", false, Some("1.97"))];
            to reports_nothing { equal(Ok(vec![])) }
        }
        when the_newer_release_is_yanked {
            let newer = vec![("1.3.0", true, Some("1.88"))];
            to reports_nothing { equal(Ok(vec![])) }
        }
        when the_requirement_admits_only_a_yanked_release {
            let requirement = "~1.5.0";
            let newer = vec![("1.5.0", true, None)];
            to fails_naming_the_requirement {
                equal(Err("no release in the index matches `~1.5.0`; revise the report".to_string()))
            }
        }
        when the_newest_release_the_requirement_admits_is_below_0_1_0 {
            let requirement = "~0.0.3";
            let published = vec![("0.0.3", false, None), ("0.0.4", false, None), ("0.1.0", false, None)];
            to fails_naming_the_requirement {
                equal(Err("the report is written for requirements whose newest admitted release is 0.1.0 or later; `~0.0.3` admits 0.0.4; revise it".to_string()))
            }
        }
        when the_newest_release_the_requirement_admits_is_0_1_0 {
            let requirement = "~0.1.0";
            let published = vec![("0.0.4", false, None), ("0.1.0", false, None)];
            let newer = vec![("0.2.0", false, None)];
            to reports_the_newer_release { equal(Ok(vec![release("0.2.0", None)])) }
        }
        when an_entry_has_a_version_that_is_not_semver {
            let newer = vec![("1.3", false, None)];
            to fails_naming_the_entry {
                equal(Err("the report does not read the index entry `{\"name\":\"dep\",\"vers\":\"1.3\",\"deps\":[],\"cksum\":\"fd93f4fd62ee9845cc50b0925272bccce6fd18e8168c4ad8a4f50eef9a93f747\",\"features\":{},\"yanked\":false,\"pubtime\":\"2026-10-01T08:58:07Z\"}`; revise it".to_string()))
            }
        }
    }

    expect(newer_releases(&index(&entries), &VersionReq::parse(">=0.8.8, <=0.8.9").unwrap())) as the_releases_of_a_crate_held_to_an_inclusive_range_of_0_y_releases {
        let published = vec![("0.8.8", false, Some("1.88")), ("0.9.0-beta2", false, Some("1.88")), ("0.8.9", false, Some("1.88"))];
        let newer: Vec<(&str, bool, Option<&str>)> = vec![];
        let entries = [published, newer].concat();

        when no_release_is_newer_than_the_range {
            to reports_nothing { equal(Ok(vec![])) }
        }
        when a_release_of_the_same_0_y_version_and_one_of_the_next_are_published {
            let newer = vec![("0.9.0", false, Some("1.88")), ("0.8.10", false, Some("1.88"))];
            to reports_both {
                equal(Ok(vec![release("0.8.10", Some("1.88")), release("0.9.0", Some("1.88"))]))
            }
        }
    }

    expect(reviews_of(reviewed, &reported(&releases))) as the_reviews_of_the_reported_releases {
        let reviewed = "# crate, version, outcome\n\nntex-http =1.3 held to the locked release line\nleptos_integration_utils =0.8.10 compared\n";
        let releases = vec![("leptos_integration_utils", "0.8.10"), ("ntex-http", "1.3.0")];

        when each_entry_covers_one_reported_release {
            to returns_the_outcome_of_each_release {
                equal(Ok(vec![Some("compared".to_string()), Some("held to the locked release line".to_string())]))
            }

            when the_release_an_entry_of_a_line_covers_is_a_later_patch_of_that_line {
                let releases = vec![("leptos_integration_utils", "0.8.10"), ("ntex-http", "1.3.4")];
                to returns_the_outcome_of_the_line {
                    equal(Ok(vec![Some("compared".to_string()), Some("held to the locked release line".to_string())]))
                }
            }
            when a_release_of_another_crate_is_reported_as_well {
                let releases = vec![("leptos_integration_utils", "0.8.10"), ("ntex-bytes", "1.10.0"), ("ntex-http", "1.3.0")];
                to returns_no_outcome_for_that_release {
                    equal(Ok(vec![Some("compared".to_string()), None, Some("held to the locked release line".to_string())]))
                }
            }
        }
        when the_list_has_no_entries {
            let reviewed = "# crate, version, outcome\n";
            to returns_no_outcome_for_each_release { equal(Ok(vec![None, None])) }
        }
        when an_entry_covers_no_reported_release {
            when no_release_of_its_crate_is_reported {
                let releases = vec![("ntex-http", "1.3.0")];
                to fails_naming_the_entry {
                    equal(Err("ci/reviewed-releases.txt: `leptos_integration_utils =0.8.10 compared` covers no release the report lists; remove or revise it".to_string()))
                }
            }
            when a_release_of_the_next_line_of_its_crate_is_reported_in_its_place {
                let releases = vec![("leptos_integration_utils", "0.8.10"), ("ntex-http", "1.4.0")];
                to fails_naming_the_entry {
                    equal(Err("ci/reviewed-releases.txt: `ntex-http =1.3 held to the locked release line` covers no release the report lists; remove or revise it".to_string()))
                }
            }
            when the_next_patch_of_the_release_it_names_is_reported_in_its_place {
                let releases = vec![("leptos_integration_utils", "0.8.11"), ("ntex-http", "1.3.0")];
                to fails_naming_the_entry {
                    equal(Err("ci/reviewed-releases.txt: `leptos_integration_utils =0.8.10 compared` covers no release the report lists; remove or revise it".to_string()))
                }
            }
            when no_release_is_reported {
                let releases = vec![];
                to fails_naming_the_first_entry {
                    equal(Err("ci/reviewed-releases.txt: `ntex-http =1.3 held to the locked release line` covers no release the report lists; remove or revise it".to_string()))
                }
            }
        }
        when two_entries_cover_one_reported_release {
            let reviewed = "ntex-http =1.3 held to the locked release line\nntex-http =1.3.0 compared\n";
            let releases = vec![("ntex-http", "1.3.0")];
            to fails_naming_the_release {
                equal(Err("ci/reviewed-releases.txt: two entries cover ntex-http =1.3.0; revise them".to_string()))
            }
        }
        when an_entry_after_the_matching_one_is_of_another_form {
            let releases = vec![("ntex-http", "1.3.0")];

            when it_has_no_outcome {
                let reviewed = "ntex-http =1.3 held to the locked release line\nntex-bytes =1.10\n";
                to fails_naming_it {
                    equal(Err("ci/reviewed-releases.txt: `ntex-bytes =1.10` is not `<crate> =<version> <outcome>` with a minor number in the version; revise the entry".to_string()))
                }
            }
            when its_requirement_is_a_caret_one {
                let reviewed = "ntex-http =1.3 held to the locked release line\nntex-bytes ^1.10 held\n";
                to fails_naming_it {
                    equal(Err("ci/reviewed-releases.txt: `ntex-bytes ^1.10 held` is not `<crate> =<version> <outcome>` with a minor number in the version; revise the entry".to_string()))
                }
            }
            when its_requirement_has_no_minor_number {
                let reviewed = "ntex-http =1.3 held to the locked release line\nntex-bytes =1 held\n";
                to fails_naming_it {
                    equal(Err("ci/reviewed-releases.txt: `ntex-bytes =1 held` is not `<crate> =<version> <outcome>` with a minor number in the version; revise the entry".to_string()))
                }
            }
        }
    }

    expect(index_url(name)) as the_index_address {
        when the_name_has_four_characters {
            let name = "ntex";
            to is_under_its_first_and_second_pair_of_characters { equal("https://index.crates.io/nt/ex/ntex".to_string()) }
        }
        when the_name_is_longer {
            let name = "leptos_integration_utils";
            to is_under_its_first_and_second_pair_of_characters {
                equal("https://index.crates.io/le/pt/leptos_integration_utils".to_string())
            }
        }
        when the_name_is_shorter {
            let name = "syn";
            to panic
        }
    }
}
