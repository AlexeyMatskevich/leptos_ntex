//! When a generation installs the regeneration of its route, and how it
//! learns whether its page is on disk.

use super::*;
use crate::static_routes::StaticPolicyError;
use lets_expect::*;

/// How the publication of a render with a reactive scope ended.
#[derive(Clone, Copy, Debug)]
enum Publication {
    Published,
    /// An error render, returned inline.
    Inline,
    Failed,
}

fn result(publication: Publication) -> StaticResult {
    match publication {
        Publication::Published => Ok(StaticOutcome::Published),
        Publication::Inline => Ok(StaticOutcome::Inline(RenderedError::new(
            String::new(),
            ntex::http::StatusCode::NOT_FOUND,
            crate::response::ResponseParts::default(),
        ))),
        Publication::Failed => {
            Err(StaticPolicyError::Render("the publication failed".to_owned()).into())
        }
    }
}

lets_expect! {
    expect(installs(bounded, &result(publication), page_published)) as a_render_with_a_reactive_scope {
        let bounded = false;
        let page_published = false;

        when it_is_published {
            let publication = Publication::Published;
            to installs_the_regeneration { be_true }
            when under_a_policy {
                let bounded = true;
                to installs_the_regeneration { be_true }
            }
        }
        when it_is_an_error_render {
            let publication = Publication::Inline;
            to installs_the_regeneration { be_true }
            when under_a_policy {
                let bounded = true;
                to installs_the_regeneration { be_true }
            }
        }
        when its_publication_fails {
            let publication = Publication::Failed;
            to installs_the_regeneration { be_true }
            when under_a_policy {
                let bounded = true;
                to installs_nothing { be_false }
                when the_page_is_on_disk {
                    let page_published = true;
                    to installs_the_regeneration { be_true }
                }
            }
        }
    }

    expect(page_on_disk(published_before, &result(publication), for_startup, installing)) as the_page_after_a_render {
        let published_before = false;
        let for_startup = false;
        let installing = false;

        when it_is_published {
            let publication = Publication::Published;
            to is_on_disk { equal(OnDisk::Known(true)) }
        }
        when it_is_an_error_render {
            let publication = Publication::Inline;
            to is_not_on_disk { equal(OnDisk::Known(false)) }
            when the_generation_knows_the_page_on_disk {
                let published_before = true;
                to is_on_disk { equal(OnDisk::Known(true)) }
            }
            when a_caller_of_try_generate_waits {
                let for_startup = true;
                to is_looked_for { equal(OnDisk::Look) }
                when the_generation_knows_the_page_on_disk {
                    let published_before = true;
                    to is_on_disk { equal(OnDisk::Known(true)) }
                }
            }
            when the_regeneration_is_still_to_be_installed_under_a_policy {
                let installing = true;
                to is_not_on_disk { equal(OnDisk::Known(false)) }
            }
        }
        when its_publication_fails {
            let publication = Publication::Failed;
            to is_not_on_disk { equal(OnDisk::Known(false)) }
            when the_generation_knows_the_page_on_disk {
                let published_before = true;
                to is_on_disk { equal(OnDisk::Known(true)) }
            }
            when a_caller_of_try_generate_waits {
                let for_startup = true;
                to is_looked_for { equal(OnDisk::Look) }
            }
            when the_regeneration_is_still_to_be_installed_under_a_policy {
                let installing = true;
                to is_looked_for { equal(OnDisk::Look) }
                when the_generation_knows_the_page_on_disk {
                    let published_before = true;
                    to is_on_disk { equal(OnDisk::Known(true)) }
                }
            }
        }
    }
}
