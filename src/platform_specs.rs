use super::*;
use crate::{fs_boundary::SiteRoot, tests::support::root::TempRoot};
use cap_std::ambient_authority;
use lets_expect::lets_expect;

/// How the directory handed to `sync_dir` was opened.
#[derive(Clone, Copy)]
enum Opened {
    /// From its own path, with ambient authority.
    FromItsPath,
    /// As the parent of a page at the top of the site root.
    AsTheSiteRootBeneathItself,
    /// As the parent of a page in a folder below the site root.
    AsAFolderBeneathTheSiteRoot,
}

/// The path `path` below the site root.
fn page(path: &str) -> crate::path::Relative {
    crate::path::AssetPath::parse(path, 0)
        .unwrap()
        .relative()
        .clone()
}

// A new entry precedes the sync, which `sync_dir` is there to record.
fn synced_directory(opened: Opened) -> Result<(), String> {
    let site = TempRoot::new("sync_dir");
    let dir = match opened {
        Opened::FromItsPath => Dir::open_ambient_dir(&*site, ambient_authority()).unwrap(),
        Opened::AsTheSiteRootBeneathItself => {
            let root = SiteRoot::existing(&site).unwrap();
            root.directory()
                .destination(&page("page.html"), |dir, name| dir.create_dir(name))
                .unwrap()
                .0
        }
        Opened::AsAFolderBeneathTheSiteRoot => {
            let root = SiteRoot::existing(&site).unwrap();
            root.directory()
                .destination(&page("folder/page.html"), |dir, name| dir.create_dir(name))
                .unwrap()
                .0
        }
    };
    dir.write("page.html", "PAGE").unwrap();
    sync_dir(&dir).map_err(|error| error.to_string())
}

lets_expect! {
    expect(synced_directory(opened)) as a_directory_capability {
        let opened = Opened::FromItsPath;
        to is_synced { equal(Ok(())) }
        when it_is_the_site_root_opened_beneath_itself {
            let opened = Opened::AsTheSiteRootBeneathItself;
            to is_synced { equal(Ok(())) }
        }
        when it_is_a_folder_opened_beneath_the_site_root {
            let opened = Opened::AsAFolderBeneathTheSiteRoot;
            to is_synced { equal(Ok(())) }
        }
    }
}
