//! Assertions over a collection whose order is not part of what a leaf
//! checks.

use lets_expect::{AssertionError, AssertionResult};

/// The items of the subject are those of `expected` in any order, each as
/// many times as `expected` has it.
///
/// A failure names the items of `expected` that the subject lacks and the
/// items of the subject that `expected` lacks, each as many times as it is
/// lacking.
pub fn contain_exactly(
    expected: &'static [&'static str],
) -> impl Fn(&Vec<String>) -> AssertionResult {
    move |actual| {
        let mut extra: Vec<&str> = actual.iter().map(String::as_str).collect();
        let mut missing: Vec<&str> = Vec::new();
        for item in expected {
            match extra.iter().position(|candidate| candidate == item) {
                Some(index) => {
                    extra.remove(index);
                }
                None => missing.push(item),
            }
        }
        if missing.is_empty() && extra.is_empty() {
            Ok(())
        } else {
            Err(AssertionError::new(vec![format!(
                "expected {expected:?} in any order, got {actual:?}: missing {missing:?}, extra {extra:?}"
            )]))
        }
    }
}
