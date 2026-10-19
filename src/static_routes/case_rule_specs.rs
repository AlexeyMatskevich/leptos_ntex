//! The case rule of a directory, read from one entry of it.

use super::*;
use crate::tests::temp_site_root;
use lets_expect::*;

/// The staging name that a publication of `page.html` stages under.
fn staging() -> String {
    scratch::staging_name(Path::new("page.html"))
        .to_string_lossy()
        .into_owned()
}

/// What [`observe_case_rule`] reads from a directory whose only entry is
/// an empty file named `name`.
fn observed_with_only(name: &str) -> CaseRule {
    let root = temp_site_root("case_rule_observation");
    fs::write(root.join(name), "").unwrap();
    observe_case_rule(&root)
}

lets_expect! {
    expect(observed_with_only(&name)) as the_case_rule_of_a_directory_with_one_entry {
        let name = "page.html".to_owned();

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
    }
}
