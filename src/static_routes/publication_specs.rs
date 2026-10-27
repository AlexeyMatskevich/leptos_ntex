//! The publication of a static page and the read of the page it stored, by
//! what the name of the page and its directories hold before.

use super::*;
use crate::tests::{run_ntex, temp_site_root};
use lets_expect::*;
use std::io::Read;

fn options(root: &Path) -> LeptosOptions {
    LeptosOptions::builder()
        .output_name("static_publication")
        .site_root(root.to_string_lossy().into_owned())
        .build()
}

fn with_status(status: StatusCode) -> Option<ResponseOptions> {
    let response = ResponseOptions::default();
    response.set_status(status);
    Some(response)
}

/// The kind of the filesystem error that a publication failed with; `None`
/// for a failure of another kind.
fn io_kind(error: StaticPolicyError) -> Option<io::ErrorKind> {
    match error {
        StaticPolicyError::Storage(StaticStorageError::Io(error)) => Some(error.kind()),
        _ => None,
    }
}

type Page = Result<(String, Option<StatusCode>), io::ErrorKind>;

/// The body and the stored status of the page in `file` under `root`, as
/// [`read_paired_static_file`] reads them.
fn stored(root: &Path, file: &Path) -> Page {
    let (mut html, parts) = read_paired_static_file(root, file).map_err(|error| error.kind())?;
    let mut body = String::new();
    html.read_to_string(&mut body)
        .map_err(|error| error.kind())?;
    Ok((body, parts.and_then(|parts| parts.status)))
}

/// The number of entries of `dir` that [`is_stray_entry`] names.
fn stray_entries(dir: &Path) -> Result<usize, io::ErrorKind> {
    let mut count = 0;
    for entry in fs::read_dir(dir).map_err(|error| error.kind())? {
        let entry = entry.map_err(|error| error.kind())?;
        count += usize::from(is_stray_entry(&entry.file_name()));
    }
    Ok(count)
}

/// What the name of the page holds before it is published.
#[derive(Clone, Copy)]
enum Before {
    /// Nothing, in the site root.
    Nothing,
    /// Nothing, and the directories that the page is in do not exist.
    MissingDirectories,
    /// A page published earlier.
    EarlierPage,
    /// A directory.
    Directory,
}

#[derive(Debug)]
struct Publication {
    published: Result<(), Option<io::ErrorKind>>,
    stored: Page,
    stray_entries: Result<usize, io::ErrorKind>,
    directory_kept: bool,
}

async fn publication(before: Before) -> Publication {
    let root = temp_site_root("static_publication");
    let options = options(&root);
    let page = match before {
        Before::MissingDirectories => "/nested/new/page",
        _ => "/page",
    };
    let file = static_path(&options, page).expect("the fixture names a stored page");
    match before {
        Before::EarlierPage => publish(
            &options,
            with_status(StatusCode::ACCEPTED),
            page,
            "earlier-body".into(),
        )
        .await
        .expect("the earlier publication"),
        Before::Directory => fs::create_dir(&file).expect("the directory of the fixture"),
        Before::Nothing | Before::MissingDirectories => {}
    }
    let published = publish(
        &options,
        with_status(StatusCode::CREATED),
        page,
        "new-body".into(),
    )
    .await
    .map_err(io_kind);
    let dir = file.parent().expect("a page file is in a directory");
    Publication {
        published,
        stored: stored(&root, &file),
        stray_entries: stray_entries(dir),
        directory_kept: file.is_dir(),
    }
}

lets_expect! {
    expect(run_ntex(publication(before))) as the_publication_of_a_static_page {
        let before = Before::Nothing;
        to stores_the_body_with_its_status { have(published) equal(Ok(())), have(stored) equal(Ok(("new-body".to_owned(), Some(StatusCode::CREATED)))) }
        to leaves_no_staged_file { have(stray_entries) equal(Ok(0_usize)) }
        when the_directories_of_the_page_are_missing {
            let before = Before::MissingDirectories;
            to creates_them_inside_the_root_and_stores_the_page { have(published) equal(Ok(())), have(stored) equal(Ok(("new-body".to_owned(), Some(StatusCode::CREATED)))) }
            to leaves_no_staged_file { have(stray_entries) equal(Ok(0_usize)) }
        }
        when an_earlier_page_is_stored {
            let before = Before::EarlierPage;
            to replaces_its_body_and_status { have(published) equal(Ok(())), have(stored) equal(Ok(("new-body".to_owned(), Some(StatusCode::CREATED)))) }
            to leaves_no_staged_file { have(stray_entries) equal(Ok(0_usize)) }
        }
        when a_directory_has_the_name_of_the_page {
            let before = Before::Directory;
            to refuses_the_publication { have(published) be_err }
            to keeps_the_directory { have(directory_kept) be_true }
            to leaves_no_staged_file { have(stray_entries) equal(Ok(0_usize)) }
        }
    }
}

/// What the name of the page `/page` holds when it is read.
#[derive(Clone, Copy)]
enum OnDisk {
    /// The page, as a publication stored it.
    Published,
    /// Nothing.
    Nothing,
    /// Nothing, and the site root does not exist.
    NoSiteRoot,
    /// A directory.
    Directory,
}

fn read_of(on_disk: OnDisk) -> Page {
    let parent = temp_site_root("static_read");
    let root = parent.join("site");
    let file = root.join("page.html");
    if !matches!(on_disk, OnDisk::NoSiteRoot) {
        fs::create_dir(&root).expect("the site root of the fixture");
    }
    match on_disk {
        OnDisk::Published => {
            let options = options(&root);
            run_ntex(async move {
                publish(
                    &options,
                    with_status(StatusCode::CREATED),
                    "/page",
                    "stored-body".into(),
                )
                .await
            })
            .expect("the publication of the page");
        }
        OnDisk::Directory => fs::create_dir(&file).expect("the directory of the fixture"),
        OnDisk::Nothing | OnDisk::NoSiteRoot => {}
    }
    stored(&root, &file)
}

lets_expect! {
    expect(read_of(on_disk)) as the_read_of_a_stored_page {
        let on_disk = OnDisk::Published;
        to returns_the_body_with_its_status { equal(Ok(("stored-body".to_owned(), Some(StatusCode::CREATED)))) }
        when no_page_is_stored {
            let on_disk = OnDisk::Nothing;
            to fails_as_not_found { equal(Err(io::ErrorKind::NotFound)) }
        }
        when the_site_root_is_missing {
            let on_disk = OnDisk::NoSiteRoot;
            to fails_as_not_found { equal(Err(io::ErrorKind::NotFound)) }
        }
        when a_directory_has_the_name_of_the_page {
            let on_disk = OnDisk::Directory;
            to refuses_it_as_not_a_regular_file { equal(Err(io::ErrorKind::InvalidInput)) }
        }
    }
}

#[cfg(all(test, unix))]
mod unix {
    use super::*;

    #[derive(Debug)]
    struct Escape {
        published: Result<(), Option<io::ErrorKind>>,
        created_outside: bool,
        read_outside: Page,
    }

    /// A publication of `/escape/new/deep/page` and a read of the page
    /// `/escape/secret`, where `escape` in the site root is a symlink to a
    /// directory outside it that holds `secret.html`.
    async fn through_an_escaping_symlink() -> Escape {
        let parent = temp_site_root("static_publication_escape");
        let root = parent.join("site");
        let outside = parent.join("outside");
        fs::create_dir(&root).expect("the site root of the fixture");
        fs::create_dir(&outside).expect("the outside directory of the fixture");
        fs::write(outside.join("secret.html"), "SECRET").expect("the outside file of the fixture");
        std::os::unix::fs::symlink(&outside, root.join("escape"))
            .expect("the symlink of the fixture");
        let published = publish(
            &options(&root),
            None,
            "/escape/new/deep/page",
            "new-body".into(),
        )
        .await
        .map_err(io_kind);
        Escape {
            published,
            created_outside: outside.join("new").exists(),
            read_outside: stored(&root, &root.join("escape/secret.html")),
        }
    }

    lets_expect! {
        expect(run_ntex(through_an_escaping_symlink())) as a_page_behind_a_symlink_that_leaves_the_root {
            to refuses_the_publication_as_denied { have(published) equal(Err(Some(io::ErrorKind::PermissionDenied))) }
            to creates_no_directory_outside_the_root { have(created_outside) be_false }
            to refuses_the_read_as_denied { have(read_outside) equal(Err(io::ErrorKind::PermissionDenied)) }
        }
    }
}
