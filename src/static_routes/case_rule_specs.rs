//! The case rule of a directory, read from one entry of it.

use super::*;
use crate::tests::support::root::TempRoot;
use lets_expect::*;

/// The staging name that a publication of `page.html` stages under.
fn staging() -> String {
    scratch::staging_name(Path::new("page.html"))
        .to_string_lossy()
        .into_owned()
}

/// How [`observe_case_rule`] reads the directory.
#[derive(Clone, Copy)]
enum Through {
    /// [`Listing::Held`] of its capability.
    TheCapability,
    /// [`Listing::Path`] of its path.
    ThePath,
}

/// What [`observe_case_rule`] reads, as `through` says, from a directory
/// whose only entry is an empty file named `name`.
fn observed_with_only(name: &str, through: Through) -> CaseRule {
    let root = TempRoot::new("case_rule_observation");
    fs::write(root.join(name), "").unwrap();
    match through {
        Through::TheCapability => {
            let dir =
                cap_std::fs::Dir::open_ambient_dir(&*root, cap_std::ambient_authority()).unwrap();
            observe_case_rule(&Listing::Held(&dir), None)
        }
        Through::ThePath => observe_case_rule(&Listing::Path(&root), None),
    }
}

lets_expect! {
    expect(observed_with_only(&name, through)) as the_case_rule_of_a_directory_with_one_entry {
        let name = "page.html".to_owned();
        let through = Through::TheCapability;

        to is_read_from_that_entry { not_equal(CaseRule::Unknown) }

        when the_entry_is_staged_by_a_publication {
            let name = staging();
            to is_not_read_from_it { equal(CaseRule::Unknown) }
        }
        when the_entry_is_staged_by_a_publication_of_0_8_0 {
            // 0.8.0 staged under `.leptos-<digest>.tmp.<pid>.<n>`.
            let name = format!("{}.4242.0", staging());
            to is_not_read_from_it { equal(CaseRule::Unknown) }
        }
        when the_entry_has_the_suffix_of_a_staging_name_without_its_prefix {
            let name = staging().replacen(".leptos-", ".page-", 1);
            to is_read_from_that_entry { not_equal(CaseRule::Unknown) }
        }
        when the_entry_has_the_prefix_of_a_staging_name_and_another_suffix {
            let name = format!("{}x", staging());
            to is_read_from_that_entry { not_equal(CaseRule::Unknown) }
        }
        when the_directory_is_read_by_its_path {
            let through = Through::ThePath;
            to is_read_from_that_entry { not_equal(CaseRule::Unknown) }
            when the_entry_is_staged_by_a_publication {
                let name = staging();
                to is_not_read_from_it { equal(CaseRule::Unknown) }
            }
        }
    }
}
