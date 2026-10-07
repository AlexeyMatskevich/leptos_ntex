use super::*;
use lets_expect::lets_expect;

/// What [`safe_subpath`] resolves `path` to, relative to a canonical site
/// root that holds the directory `subdir` with the file `page.txt`. `path` is
/// one that [`crate::path::AssetPath`] accepts.
fn resolved_under_root(path: &str) -> Option<PathBuf> {
    let root = crate::tests::temp_site_root("safe_subpath");
    std::fs::create_dir_all(root.join("subdir")).unwrap();
    std::fs::write(root.join("subdir/page.txt"), "page").unwrap();
    let canon_root = root.canonicalize().unwrap();
    let asset = crate::path::AssetPath::parse(path, 0).expect("an accepted path");
    safe_subpath(&canon_root, &asset)
        .map(|target| target.strip_prefix(&canon_root).unwrap().to_path_buf())
}

lets_expect! {
    expect(resolved_under_root(path)) as the_resolved_served_file {
        let path = "/subdir/page.txt";

        to resolves_the_regular_file { equal(Some(PathBuf::from("subdir/page.txt"))) }

        when the_target_is_a_directory {
            let path = "/subdir";
            to resolves_nothing { equal(None) }
        }

        when the_target_does_not_exist {
            let path = "/subdir/missing.txt";
            to resolves_nothing { equal(None) }
        }
    }
}
