//! The read of a stored page under the publication lock of the directory of
//! the page: which lock the read waits for, that a publisher who comes
//! between the opens of the HTML and of the metadata record waits for the
//! read, that the second attempt of a read waits for a publisher who holds
//! the lock, and which file of the lock a read takes when reads before it
//! kept one.

use super::publication_fixture::{HeaderFields, generation_field, parts_read};
use super::*;
use crate::checkpoint::{BlockingAction, Key, arm_blocking};
use crate::tests::support::{self, gate::gate, root::TempRoot};
use lets_expect::*;
use ntex::http::header;
use std::{io::Read as _, os::unix::fs::MetadataExt};

/// What a read gives of the response parts of a page, as [`parts_read`]
/// gives it.
type PartsRead = Option<(Option<StatusCode>, HeaderFields)>;

/// The route of the page, whose directory `sub` is not the site root.
const ROUTE: &str = "/sub/page";

/// Options of a site whose root is `root`.
fn options_of(root: &Path) -> LeptosOptions {
    LeptosOptions::builder()
        .output_name("locked_read")
        .site_root(root.to_string_lossy().into_owned())
        .build()
}

/// Publishes `body` as the page `route` of `options` with `status` and the
/// header field `x-generation: {generation}`.
async fn publish_generation(
    options: &LeptosOptions,
    route: &str,
    status: StatusCode,
    generation: &'static str,
    body: &'static str,
) -> Result<(), String> {
    let response = ResponseOptions::default();
    response.set_status(status);
    response.insert_header(
        header::HeaderName::from_static("x-generation"),
        header::HeaderValue::from_static(generation),
    );
    publish(options, Some(response), route, body.into())
        .await
        .map_err(|error| error.to_string())
}

/// The body of the HTML that a read returned and the response parts with
/// it.
fn returned((mut html, parts): (Representation, Option<ResponseParts>)) -> (String, PartsRead) {
    let mut body = String::new();
    html.read_to_string(&mut body).unwrap();
    (body, parts_read(parts))
}

/// `step` with the outcome of a read that ended before it.
fn ended<E: std::fmt::Display>(
    step: &str,
    read: Result<io::Result<(Representation, Option<ResponseParts>)>, E>,
) -> String {
    match read {
        Ok(Ok(_)) => format!("{step} with a page"),
        Ok(Err(error)) => format!("{step}: {error}"),
        Err(error) => format!("{step}, its task ended: {error}"),
    }
}

/// What the name of the page holds before the read.
#[derive(Clone, Copy)]
enum Kept {
    /// The HTML `old-body` without a metadata record.
    HtmlWithoutRecord,
    /// The pair `old-body` with the status `201` and `x-generation: old`.
    Pair,
}

/// Who holds the publication lock of the directory of the page.
#[derive(Clone, Copy)]
enum PageLock {
    /// A publisher of the page, with the status `202`, `x-generation: new`
    /// and the body `new-body`, which made the metadata directory and has
    /// not renamed its record.
    HeldByAPublisher,
    /// Nobody; the file of the lock exists.
    Free,
    /// Nobody; the directory has no file of the lock.
    NoFile,
}

/// Who holds the publication lock of the site root.
#[derive(Clone, Copy)]
enum RootLock {
    /// Nobody; the file of the lock does not exist.
    Absent,
    /// The specification, exclusively; a lock that would wait for it fails
    /// with `WouldBlock` instead.
    Held,
}

/// What a read of the page gave.
#[derive(Debug, PartialEq)]
struct Read {
    /// Whether the read found the lock of the directory of the page held.
    waited: bool,
    /// The body of the HTML that it returned.
    body: String,
    /// The response parts that it returned.
    parts: PartsRead,
}

/// A read of the page `/sub/page` that holds `kept`, while `page` and
/// `root_lock` hold the locks; the error of the read, or of a step whose
/// event did not come.
async fn read_below_the_site_root(
    kept: Kept,
    page: PageLock,
    root_lock: RootLock,
) -> Result<Read, String> {
    let root = TempRoot::new("locked_read");
    let options = options_of(&root);
    let path = root.join("sub").join("page.html");
    match kept {
        Kept::HtmlWithoutRecord => {
            fs::create_dir(path.parent().unwrap()).unwrap();
            fs::write(&path, "old-body").unwrap();
            if matches!(page, PageLock::Free) {
                // Another page of the directory makes the file of its lock.
                publish_generation(&options, "/sub/other", StatusCode::OK, "other", "other")
                    .await?;
            }
        }
        Kept::Pair => {
            publish_generation(&options, ROUTE, StatusCode::CREATED, "old", "old-body").await?;
            if matches!(page, PageLock::NoFile) {
                fs::remove_file(path.with_file_name(PUBLICATION_LOCK)).unwrap();
            }
        }
    }
    let (publisher, mut renaming) = match page {
        PageLock::HeldByAPublisher => {
            let (renaming, held) = gate();
            let armed = arm_blocking(
                BlockingStep::Publication(PublicationStep::MetadataRename),
                Key::Path(path.clone()),
                BlockingAction::Hold(held),
            );
            let options = options.clone();
            let publisher = Box::pin(ntex::rt::spawn(async move {
                publish_generation(&options, ROUTE, StatusCode::ACCEPTED, "new", "new-body").await
            }));
            (Some((publisher, armed)), Some(renaming))
        }
        PageLock::Free | PageLock::NoFile => (None, None),
    };
    let publisher = match (publisher, renaming.as_mut()) {
        (Some((publisher, armed)), Some(renaming)) => {
            let reached = Box::pin(renaming.reached("the publisher renames its record"));
            match futures::future::select(reached, publisher).await {
                futures::future::Either::Left(((), publisher)) => Some((publisher, armed)),
                futures::future::Either::Right((ended, _)) => {
                    return Err(format!("the publisher ended before its rename: {ended:?}"));
                }
            }
        }
        _ => None,
    };
    let _root_lock = match root_lock {
        RootLock::Absent => None,
        RootLock::Held => {
            let file = root.join(PUBLICATION_LOCK);
            let lock = fs::File::create(&file).unwrap();
            fs4::FileExt::try_lock(&lock).expect("nobody else holds the lock of the site root");
            let refuses = crate::tests::lock_contention_at(
                &file,
                BlockingAction::Fail(io::ErrorKind::WouldBlock),
            )
            .expect("the file of the lock of the site root exists");
            Some((lock, refuses))
        }
    };
    let (contended, found) = futures::channel::oneshot::channel();
    let contention = crate::tests::lock_contention_at(
        &path.with_file_name(PUBLICATION_LOCK),
        BlockingAction::Run(Box::new(move || {
            let _ = contended.send(());
            Ok(())
        })),
    );
    assert_eq!(
        contention.is_some(),
        !matches!(page, PageLock::NoFile),
        "the file of the lock of the directory of the page exists unless the fixture left none"
    );
    // Without that file the sender is gone and no read finds the lock held.
    let found = Box::pin(async move {
        if found.await.is_err() {
            futures::future::pending::<()>().await;
        }
    });
    let reader = Box::pin(ntex::rt::spawn_blocking({
        let root = root.to_path_buf();
        let path = path.clone();
        move || read_page(&root, &path)
    }));
    let earlier = support::runtime::within(
        "the read finds the lock of the directory held or returns",
        futures::future::select(found, reader),
    )
    .await;
    drop(renaming);
    let published = match publisher {
        Some((publisher, _armed)) => Some(publisher.await),
        None => None,
    };
    let (waited, read) = match earlier {
        futures::future::Either::Left((_, reader)) => (true, reader.await),
        futures::future::Either::Right((read, _)) => (false, read),
    };
    if let Some(published) = published {
        published
            .map_err(|error| format!("the publisher task ended: {error}"))?
            .map_err(|error| format!("the publication failed: {error}"))?;
    }
    let (body, parts) = returned(
        read.map_err(|error| format!("the read task ended: {error}"))?
            .map_err(|error| format!("the read failed: {error}"))?,
    );
    Ok(Read {
        waited,
        body,
        parts,
    })
}

// A read of a page below the site root looks for the lock in the directory
// of the page alone, and waits there for the publisher who holds it.
lets_expect! {
    expect(support::runtime::run(move || read_below_the_site_root(kept, page, root_lock))) as the_lock_that_a_read_waits_for {
        let kept = Kept::HtmlWithoutRecord;
        let page = PageLock::HeldByAPublisher;
        let root_lock = RootLock::Absent;
        to waits_for_the_publisher_and_reads_its_pair {
            equal(Ok(Read { waited: true, body: "new-body".to_owned(), parts: Some((Some(StatusCode::ACCEPTED), generation_field("new"))) }))
        }
        when the_pair_is_stored {
            let kept = Kept::Pair;
            to waits_for_the_publisher_and_reads_its_pair {
                equal(Ok(Read { waited: true, body: "new-body".to_owned(), parts: Some((Some(StatusCode::ACCEPTED), generation_field("new"))) }))
            }
        }
        when the_lock_of_the_site_root_is_held {
            let root_lock = RootLock::Held;
            to waits_for_the_publisher_alone_and_reads_its_pair {
                equal(Ok(Read { waited: true, body: "new-body".to_owned(), parts: Some((Some(StatusCode::ACCEPTED), generation_field("new"))) }))
            }
            when the_pair_is_stored {
                let kept = Kept::Pair;
                to waits_for_the_publisher_alone_and_reads_its_pair {
                    equal(Ok(Read { waited: true, body: "new-body".to_owned(), parts: Some((Some(StatusCode::ACCEPTED), generation_field("new"))) }))
                }
            }
        }
        // A free lock of the directory beside an absent lock of the site
        // root is the read of `the_stored_page_outcome`. A page in the site
        // root has the site root as its directory.
        when the_lock_of_the_directory_is_free {
            let page = PageLock::Free;
            when the_lock_of_the_site_root_is_held {
                let root_lock = RootLock::Held;
                to reads_the_stored_html_without_waiting {
                    equal(Ok(Read { waited: false, body: "old-body".to_owned(), parts: None }))
                }
                when the_pair_is_stored {
                    let kept = Kept::Pair;
                    to reads_the_stored_pair_without_waiting {
                        equal(Ok(Read { waited: false, body: "old-body".to_owned(), parts: Some((Some(StatusCode::CREATED), generation_field("old"))) }))
                    }
                }
            }
        }
        // Beside an absent lock of the site root, a directory without the
        // file of its lock is read as `lockless_read_tests` describes.
        when the_directory_has_no_file_of_its_lock {
            let page = PageLock::NoFile;
            when the_lock_of_the_site_root_is_held {
                let root_lock = RootLock::Held;
                to reads_the_stored_html_without_waiting {
                    equal(Ok(Read { waited: false, body: "old-body".to_owned(), parts: None }))
                }
                when the_pair_is_stored {
                    let kept = Kept::Pair;
                    to reads_the_stored_pair_without_waiting {
                        equal(Ok(Read { waited: false, body: "old-body".to_owned(), parts: Some((Some(StatusCode::CREATED), generation_field("old"))) }))
                    }
                }
            }
        }
    }
}

/// Which attempt of a read takes the lock of the directory of the page.
#[derive(Clone, Copy)]
enum LockTakenBy {
    /// The first, which finds the lock file.
    TheFirstAttempt,
    /// The second, after a first attempt that found no lock file.
    TheSecondAttempt,
}

/// The generation whose HTML a read returned.
#[derive(Debug, PartialEq)]
enum Html {
    /// The one that the read opened under the lock.
    OpenedUnderTheLock,
    /// Another one.
    Another,
}

/// What a read under the lock and a publisher who came while the read held
/// the HTML gave.
#[derive(Debug, PartialEq)]
struct Opened {
    /// Whether the publisher found the lock held.
    publisher_waited: bool,
    /// The HTML that the read returned.
    html: Html,
    /// The response parts that the read returned.
    parts: PartsRead,
}

/// A read of the page `/sub/page` that holds the lock of its directory on
/// `attempt`, during which a publisher comes after the read opened the HTML
/// under the lock and before it opens the metadata record. Every
/// generation has the same HTML bytes and differs in its status and in
/// `x-generation`, so a torn pair passes the digest check.
async fn publisher_between_the_opens(attempt: LockTakenBy) -> Result<Opened, String> {
    let root = TempRoot::new("locked_read_pair");
    let options = options_of(&root);
    let path = root.join("sub").join("page.html");
    let key = || Key::Path(path.canonicalize().unwrap());
    let next = |status, generation| {
        let options = options.clone();
        Box::pin(ntex::rt::spawn(async move {
            publish_generation(&options, ROUTE, status, generation, "same-body").await
        }))
    };
    publish_generation(&options, ROUTE, StatusCode::CREATED, "first", "same-body").await?;
    let lock = path.with_file_name(PUBLICATION_LOCK);
    let (mut pinned, held_at_pin) = gate();
    let _pinned = arm_blocking(
        BlockingStep::LockedHtmlPinned,
        key(),
        BlockingAction::Hold(held_at_pin),
    );
    let start_read = || {
        Box::pin(ntex::rt::spawn_blocking({
            let root = root.to_path_buf();
            let path = path.clone();
            move || read_page(&root, &path)
        }))
    };
    let (reader, opened_inode, publisher) = match attempt {
        LockTakenBy::TheFirstAttempt => {
            let inode = fs::metadata(&path).unwrap().ino();
            let reader = start_read();
            let reached = Box::pin(pinned.reached("the read opens the HTML under the lock"));
            let reader = match futures::future::select(reached, reader).await {
                futures::future::Either::Left(((), reader)) => reader,
                futures::future::Either::Right((read, _)) => {
                    return Err(ended("the read returned before its open", read));
                }
            };
            (reader, inode, (StatusCode::ACCEPTED, "second"))
        }
        LockTakenBy::TheSecondAttempt => {
            fs::remove_file(&lock).unwrap();
            let (mut validated, held_at_validation) = gate();
            let _validated = arm_blocking(
                BlockingStep::LocklessSnapshotValidated,
                key(),
                BlockingAction::Hold(held_at_validation),
            );
            let reader = start_read();
            let reached = Box::pin(validated.reached("the read makes its first attempt"));
            let reader = match futures::future::select(reached, reader).await {
                futures::future::Either::Left(((), reader)) => reader,
                futures::future::Either::Right((read, _)) => {
                    return Err(ended("the read returned before its first attempt", read));
                }
            };
            next(StatusCode::ACCEPTED, "second")
                .await
                .map_err(|error| error.to_string())??;
            let inode = fs::metadata(&path).unwrap().ino();
            drop(validated);
            let reached = Box::pin(pinned.reached("the read opens the HTML under the lock"));
            let reader = match futures::future::select(reached, reader).await {
                futures::future::Either::Left(((), reader)) => reader,
                futures::future::Either::Right((read, _)) => {
                    return Err(ended("the read returned before its open", read));
                }
            };
            (
                reader,
                inode,
                (StatusCode::NON_AUTHORITATIVE_INFORMATION, "third"),
            )
        }
    };
    let (contended, found) = futures::channel::oneshot::channel();
    let _contention = crate::tests::lock_contention_at(
        &lock,
        BlockingAction::Run(Box::new(move || {
            let _ = contended.send(());
            Ok(())
        })),
    )
    .expect("the file of the lock of the directory of the page exists");
    let publisher = next(publisher.0, publisher.1);
    let earlier = support::runtime::within(
        "the publisher finds the lock held or ends",
        futures::future::select(found, publisher),
    )
    .await;
    drop(pinned);
    let (publisher_waited, published) = match earlier {
        futures::future::Either::Left((_, publisher)) => (true, publisher.await),
        futures::future::Either::Right((published, _)) => (false, published),
    };
    published
        .map_err(|error| format!("the publisher task ended: {error}"))?
        .map_err(|error| format!("the publication failed: {error}"))?;
    let (html, parts) = reader
        .await
        .map_err(|error| format!("the read task ended: {error}"))?
        .map_err(|error| format!("the read failed: {error}"))?;
    let html = if html.file().metadata().unwrap().ino() == opened_inode {
        Html::OpenedUnderTheLock
    } else {
        Html::Another
    };
    Ok(Opened {
        publisher_waited,
        html,
        parts: parts_read(parts),
    })
}

// A read holds the lock of the directory of its page from before its open
// of the HTML until after its open of the metadata record, on its first
// attempt and on its second, so it returns the pair of one generation.
lets_expect! {
    expect(support::runtime::run(move || publisher_between_the_opens(attempt))) as a_publisher_between_the_opens_of_a_read_under_the_lock {
        let attempt = LockTakenBy::TheFirstAttempt;
        to waits_and_the_read_returns_the_pair_whose_html_it_opened {
            equal(Ok(Opened { publisher_waited: true, html: Html::OpenedUnderTheLock, parts: Some((Some(StatusCode::CREATED), generation_field("first"))) }))
        }
        when the_read_takes_the_lock_on_its_second_attempt {
            let attempt = LockTakenBy::TheSecondAttempt;
            to waits_and_the_read_returns_the_pair_whose_html_it_opened {
                equal(Ok(Opened { publisher_waited: true, html: Html::OpenedUnderTheLock, parts: Some((Some(StatusCode::ACCEPTED), generation_field("second"))) }))
            }
        }
    }
}

/// The generation whose HTML a read returned, by the inode of the file.
#[derive(Debug, PartialEq)]
enum Generation {
    /// The one that the fixture stored first.
    First,
    /// The one that the publisher wrote.
    Second,
    /// Another one.
    Another,
}

/// What a read gave whose second attempt met a publisher.
#[derive(Debug, PartialEq)]
struct Retried {
    /// Whether the second attempt found the lock of the directory held.
    waited: bool,
    /// The HTML that the read returned.
    html: Generation,
    /// The response parts that the read returned.
    parts: PartsRead,
}

/// A read of the page `/sub/page`, stored with the status `201` and
/// `x-generation: first`, whose directory has no file of its lock at the
/// first attempt of the read. Before the second attempt a publisher with
/// the status `202` and `x-generation: second` holds the lock and has not
/// renamed its record. Both generations have the same HTML bytes.
async fn publisher_at_the_second_attempt() -> Result<Retried, String> {
    let root = TempRoot::new("locked_read_retry");
    let options = options_of(&root);
    let path = root.join("sub").join("page.html");
    publish_generation(&options, ROUTE, StatusCode::CREATED, "first", "same-body").await?;
    // Open until the end, so that no later file takes its inode.
    let first = fs::File::open(&path).unwrap();
    let first_inode = first.metadata().unwrap().ino();
    let lock = path.with_file_name(PUBLICATION_LOCK);
    fs::remove_file(&lock).unwrap();
    let (mut validated, held_at_validation) = gate();
    let _validated = arm_blocking(
        BlockingStep::LocklessSnapshotValidated,
        Key::Path(path.canonicalize().unwrap()),
        BlockingAction::Hold(held_at_validation),
    );
    let reader = Box::pin(ntex::rt::spawn_blocking({
        let root = root.to_path_buf();
        let path = path.clone();
        move || read_page(&root, &path)
    }));
    let reached = Box::pin(validated.reached("the read makes its first attempt"));
    let reader = match futures::future::select(reached, reader).await {
        futures::future::Either::Left(((), reader)) => reader,
        futures::future::Either::Right((read, _)) => {
            return Err(ended("the read returned before its first attempt", read));
        }
    };
    let (mut renaming, held_at_rename) = gate();
    let _renaming = arm_blocking(
        BlockingStep::Publication(PublicationStep::MetadataRename),
        Key::Path(path.clone()),
        BlockingAction::Hold(held_at_rename),
    );
    let publisher = Box::pin(ntex::rt::spawn({
        let options = options.clone();
        async move {
            publish_generation(&options, ROUTE, StatusCode::ACCEPTED, "second", "same-body").await
        }
    }));
    let reached = Box::pin(renaming.reached("the publisher renames its record"));
    let publisher = match futures::future::select(reached, publisher).await {
        futures::future::Either::Left(((), publisher)) => publisher,
        futures::future::Either::Right((ended, _)) => {
            return Err(format!("the publisher ended before its rename: {ended:?}"));
        }
    };
    let (contended, found) = futures::channel::oneshot::channel();
    let _contention = crate::tests::lock_contention_at(
        &lock,
        BlockingAction::Run(Box::new(move || {
            let _ = contended.send(());
            Ok(())
        })),
    )
    .expect("the publisher made the file of the lock of the directory of the page");
    drop(validated);
    let earlier = support::runtime::within(
        "the second attempt of the read finds the lock held or the read returns",
        futures::future::select(found, reader),
    )
    .await;
    drop(renaming);
    publisher
        .await
        .map_err(|error| format!("the publisher task ended: {error}"))?
        .map_err(|error| format!("the publication failed: {error}"))?;
    let second_inode = fs::metadata(&path).unwrap().ino();
    let (waited, read) = match earlier {
        futures::future::Either::Left((_, reader)) => (true, reader.await),
        futures::future::Either::Right((read, _)) => (false, read),
    };
    let (html, parts) = read
        .map_err(|error| format!("the read task ended: {error}"))?
        .map_err(|error| format!("the read failed: {error}"))?;
    let inode = html.file().metadata().unwrap().ino();
    let html = if inode == first_inode {
        Generation::First
    } else if inode == second_inode {
        Generation::Second
    } else {
        Generation::Another
    };
    drop(first);
    Ok(Retried {
        waited,
        html,
        parts: parts_read(parts),
    })
}

// On its second attempt a read waits for a publisher that holds the lock of
// the directory of its page and has not renamed its record, and then opens
// both files of the pair under the lock. A publisher in that place at the
// first attempt is in `the_lock_that_a_read_waits_for`.
lets_expect! {
    expect(support::runtime::run(publisher_at_the_second_attempt)) as the_second_attempt_of_a_read_while_a_publisher_holds_the_lock {
        to waits_and_returns_the_pair_of_the_publisher {
            equal(Ok(Retried { waited: true, html: Generation::Second, parts: Some((Some(StatusCode::ACCEPTED), generation_field("second"))) }))
        }
    }
}

/// What a read of a page under a site root that the leaf holds gave.
#[derive(Debug, PartialEq)]
enum Served {
    /// The page: the response parts that it returned and the body of its
    /// HTML.
    Page(PartsRead, String),
    /// [`Unread::Damaged`].
    Damaged,
    /// [`Unread::Failed`], with the kind of its error.
    Failed(io::ErrorKind),
    /// [`Unread::Absent`].
    Absent,
}

/// The page with the status `status`, `x-generation: {generation}` and the
/// body `body`.
fn page(status: StatusCode, generation: &str, body: &str) -> Served {
    Served::Page(
        Some((Some(status), generation_field(generation))),
        body.to_owned(),
    )
}

/// Where the file of the page of a leaf is.
#[derive(Clone, Copy)]
enum PageIn {
    /// `page.html`, of the route `/page`, in the site root itself.
    TheSiteRoot,
    /// `sub/page.html`, of the route `/sub/page`, in the directory `sub`
    /// below the site root.
    Sub,
}

impl PageIn {
    /// The route of the page.
    fn route(self) -> &'static str {
        match self {
            Self::TheSiteRoot => "/page",
            Self::Sub => ROUTE,
        }
    }

    /// The path of the file of the page below the site root.
    fn file(self) -> &'static str {
        match self {
            Self::TheSiteRoot => "page.html",
            Self::Sub => "sub/page.html",
        }
    }
}

/// What [`read_paired_static_file`] of the file of `page` under the
/// directory of `site` gives.
fn served_from(site: &crate::fs_boundary::SiteRoot, page: PageIn) -> Served {
    let file = crate::path::AssetPath::parse(page.file(), 0).expect("an accepted path");
    match read_paired_static_file(
        site.directory(),
        file.relative(),
        publication_fixture::settled_read_moment(),
    ) {
        Ok(read) => {
            let (body, parts) = returned(read);
            Served::Page(parts, body)
        }
        Err(Unread::Damaged(_)) => Served::Damaged,
        Err(Unread::Failed(error)) => Served::Failed(error.kind()),
        Err(Unread::Absent(_)) => Served::Absent,
    }
}

/// [`served_from`] of `site` and `page` on a thread of the blocking pool.
fn served_apart(
    site: &Arc<crate::fs_boundary::SiteRoot>,
    page: PageIn,
) -> std::pin::Pin<Box<ntex::rt::BlockingResult<Served>>> {
    let site = site.clone();
    Box::pin(ntex::rt::spawn_blocking(move || served_from(&site, page)))
}

/// What came before the name of the lock of the directory of the page
/// changed.
#[derive(Clone, Copy)]
enum Before {
    /// No read of the page.
    NoRead,
    /// A read that served the page.
    AReadOfThePage,
}

/// What the name of the publication lock of the directory of the page
/// holds once it changed.
#[derive(Clone, Copy)]
enum AtTheLockName {
    /// The file of the lock that the publication of the page made.
    TheFileOfTheLock,
    /// Nothing: the file has been removed.
    Nothing,
    /// Another regular file.
    AnotherFile,
    /// A symlink to a regular file of the directory.
    ASymlinkToAFile,
    /// A directory.
    ADirectory,
    /// The file of the lock, with every permission taken from it.
    TheFileWithoutPermissions,
}

/// The publication of the page that comes while the first read of
/// [`Reads`] holds the HTML of the page.
#[derive(Clone, Copy)]
enum Next {
    /// None comes.
    Nothing,
    /// The status `202`, `x-generation: second` and the body `second-body`.
    AnotherBody,
    /// The status `202`, `x-generation: second` and the body of the stored
    /// page, `first-body`.
    TheSameBody,
}

/// What became of the publication of [`Next`].
#[derive(Debug, PartialEq)]
enum Publication {
    /// None came.
    NoneCame,
    /// It found the lock held by the read, and was done once the read went
    /// on.
    WaitedForTheRead,
    /// It was done while the read held the HTML.
    DoneWhileTheReadStood,
    /// It failed.
    Failed,
}

/// What two reads of a page under one site root gave once something
/// changed.
#[derive(Debug, PartialEq)]
struct Reads {
    /// What the first read gave.
    read: Served,
    /// What became of the publication that came during the first read.
    publication: Publication,
    /// What the read after it gave.
    next_read: Served,
    /// How many times the reads since the site root was opened opened the
    /// file of a lock by its name.
    lock_entries_opened: u64,
}

/// Two reads of `page` under `site`; during the first, held after it
/// opened the HTML under its lock, `next` comes as a publication of
/// `options`, and `found` says when its publisher finds a lock held.
/// `opened` counts the opens of the files of locks by their names.
async fn two_reads(
    site: &Arc<crate::fs_boundary::SiteRoot>,
    options: &LeptosOptions,
    page: PageIn,
    next: Next,
    found: &mut futures::channel::mpsc::UnboundedReceiver<()>,
    opened: &crate::checkpoint::Watch,
) -> Result<Reads, String> {
    let body = match next {
        Next::Nothing => {
            let read = served_from(site, page);
            let next_read = served_from(site, page);
            return Ok(Reads {
                read,
                publication: Publication::NoneCame,
                next_read,
                lock_entries_opened: opened.passes(),
            });
        }
        Next::AnotherBody => "second-body",
        Next::TheSameBody => "first-body",
    };
    let (mut pinned, held_at_pin) = gate();
    let _pinned = arm_blocking(
        BlockingStep::LockedHtmlPinned,
        Key::Path(site.directory().canonical().join(page.file())),
        BlockingAction::Hold(held_at_pin),
    );
    let reader = served_apart(site, page);
    let reached = Box::pin(pinned.reached("the read opens the HTML under its lock"));
    let reader = match futures::future::select(reached, reader).await {
        futures::future::Either::Left(((), reader)) => reader,
        futures::future::Either::Right((read, _)) => {
            return Err(format!("the read returned before its open: {read:?}"));
        }
    };
    let publisher = Box::pin(ntex::rt::spawn({
        let options = options.clone();
        let route = page.route();
        async move { publish_generation(&options, route, StatusCode::ACCEPTED, "second", body).await }
    }));
    let earlier = support::runtime::within(
        "the publisher finds the lock held or ends",
        futures::future::select(found.next(), publisher),
    )
    .await;
    drop(pinned);
    let (waited, published) = match earlier {
        futures::future::Either::Left((_, publisher)) => (true, publisher.await),
        futures::future::Either::Right((published, _)) => (false, published),
    };
    let publication =
        match published.map_err(|error| format!("the publisher task ended: {error}"))? {
            Ok(()) if waited => Publication::WaitedForTheRead,
            Ok(()) => Publication::DoneWhileTheReadStood,
            Err(_) => Publication::Failed,
        };
    let read = reader
        .await
        .map_err(|error| format!("the read task ended: {error}"))?;
    let next_read = served_from(site, page);
    Ok(Reads {
        read,
        publication,
        next_read,
        lock_entries_opened: opened.passes(),
    })
}

/// A publisher who finds the file of the lock at `lock` held, at the time
/// of this call, sends on `contended`.
fn contention_at(
    lock: &Path,
    contended: &futures::channel::mpsc::UnboundedSender<()>,
) -> Option<crate::checkpoint::Armed> {
    let contended = contended.clone();
    crate::tests::lock_contention_at(
        lock,
        BlockingAction::Run(Box::new(move || {
            let _ = contended.unbounded_send(());
            Ok(())
        })),
    )
}

/// [`two_reads`] of `page`, stored with the status `201`,
/// `x-generation: first` and the body `first-body`, under one site root,
/// after `before`, once the name of the lock of the directory of the page
/// holds `at`.
async fn reads_of_the_page(
    page: PageIn,
    before: Before,
    at: AtTheLockName,
    next: Next,
) -> Result<Reads, String> {
    use crate::checkpoint::{Observed, watch};
    let root = TempRoot::new("held_lock_read");
    let options = options_of(&root);
    let lock = root.join(page.file()).with_file_name(PUBLICATION_LOCK);
    publish_generation(
        &options,
        page.route(),
        StatusCode::CREATED,
        "first",
        "first-body",
    )
    .await?;
    let site = crate::fs_boundary::SiteRoot::existing(&root).map_err(|error| error.to_string())?;
    let opened = watch(Observed::LockEntryOpened, Key::address(site.directory()));
    if let Before::AReadOfThePage = before {
        let first = served_from(&site, page);
        if first != the_first_page() {
            return Err(format!("the first read gave {first:?}"));
        }
    }
    // A publisher who finds the file that the publication made, or the
    // file that takes its name, held says so.
    let (contended, mut found) = futures::channel::mpsc::unbounded();
    let _contention = contention_at(&lock, &contended)
        .expect("the file of the lock of the directory of the page exists");
    match at {
        AtTheLockName::TheFileOfTheLock => {}
        AtTheLockName::Nothing => fs::remove_file(&lock).unwrap(),
        AtTheLockName::AnotherFile => {
            let another = lock.with_file_name("another");
            fs::write(&another, "").unwrap();
            fs::rename(&another, &lock).unwrap();
        }
        AtTheLockName::ASymlinkToAFile => {
            fs::write(lock.with_file_name("target"), "").unwrap();
            fs::remove_file(&lock).unwrap();
            std::os::unix::fs::symlink("target", &lock).unwrap();
        }
        AtTheLockName::ADirectory => {
            fs::remove_file(&lock).unwrap();
            fs::create_dir(&lock).unwrap();
        }
        AtTheLockName::TheFileWithoutPermissions => {
            crate::tests::support::mode::set(&lock, 0o000).unwrap();
        }
    }
    let _contention_after = match at {
        AtTheLockName::AnotherFile => contention_at(&lock, &contended),
        _ => None,
    };
    two_reads(&site, &options, page, next, &mut found, &opened).await
}

/// The reads of each page, by its route.
type ReadsOfEachPage = Vec<(&'static str, Result<Reads, String>)>;

/// [`reads_of_the_page`] of the page in the site root and of the page
/// below it, after no read, with `at` at the name of the lock and no
/// publication.
async fn first_reads_of_each_page(at: AtTheLockName) -> ReadsOfEachPage {
    let mut reads = Vec::new();
    for page in [PageIn::TheSiteRoot, PageIn::Sub] {
        let read = reads_of_the_page(page, Before::NoRead, at, Next::Nothing).await;
        reads.push((page.route(), read));
    }
    reads
}

/// The reads of each page are `Ok(expected)`; the failure names each page
/// whose reads are not.
fn each_be(expected: Reads) -> impl Fn(&ReadsOfEachPage) -> AssertionResult {
    move |reads| {
        let others: Vec<String> = reads
            .iter()
            .filter(|(_, read)| read.as_ref() != Ok(&expected))
            .map(|(route, read)| format!("{route}: {read:?}"))
            .collect();
        if others.is_empty() {
            Ok(())
        } else {
            Err(AssertionError::new(others))
        }
    }
}

/// [`Reads`] that each give `served`, without a publication, after
/// `opened` opens of the file of a lock.
fn both(served: fn() -> Served, opened: u64) -> Reads {
    Reads {
        read: served(),
        publication: Publication::NoneCame,
        next_read: served(),
        lock_entries_opened: opened,
    }
}

/// The page `first`.
fn the_first_page() -> Served {
    page(StatusCode::CREATED, "first", "first-body")
}

/// [`Unread::Failed`] with an error of the kind `InvalidData`.
fn invalid_data() -> Served {
    Served::Failed(io::ErrorKind::InvalidData)
}

/// [`Unread::Failed`] with an error of the kind `PermissionDenied`.
fn permission_denied() -> Served {
    Served::Failed(io::ErrorKind::PermissionDenied)
}

// A read that finds no lock file kept opens the entry at the name of the
// lock as a publisher opens it, in the site root as below it: a regular
// file is locked, no entry gives a read without a lock, and another kind
// of entry or a file that cannot be opened fails the read. Another regular
// file at the name is the file of the lock when no read came before.
lets_expect! {
    expect(support::runtime::run(move || first_reads_of_each_page(at))) as reads_of_a_page_whose_lock_no_read_opened_before {
        let at = AtTheLockName::TheFileOfTheLock;
        to read_the_page_from_one_open_of_the_lock { each_be(both(the_first_page, 1)) }
        when the_name_of_the_lock_holds_nothing {
            let at = AtTheLockName::Nothing;
            to read_the_page_without_a_lock { each_be(both(the_first_page, 0)) }
        }
        when a_symlink_to_a_file_takes_the_name_of_the_lock {
            let at = AtTheLockName::ASymlinkToAFile;
            to fail_as_an_entry_that_is_not_a_regular_file { each_be(both(invalid_data, 0)) }
        }
        when a_directory_takes_the_name_of_the_lock {
            let at = AtTheLockName::ADirectory;
            to fail_as_an_entry_that_is_not_a_regular_file { each_be(both(invalid_data, 0)) }
        }
        when the_file_of_the_lock_has_no_permissions {
            let at = AtTheLockName::TheFileWithoutPermissions;
            to fail_with_the_refusal_of_its_open { each_be(both(permission_denied, 0)) }
        }
    }
}

/// [`Reads`] with the page `first` in both reads, without a publication,
/// after one open of the file of the lock.
fn the_first_page_from_one_open() -> Result<Reads, String> {
    Ok(both(the_first_page, 1))
}

/// [`Reads`] of a publication that fails at the lock that it cannot open,
/// with the page `first` in both reads after one open of the file of the
/// lock.
fn a_failed_publication_between_two_first_pages() -> Result<Reads, String> {
    Ok(Reads {
        publication: Publication::Failed,
        ..both(the_first_page, 1)
    })
}

// A read keeps the file of the lock that it opened for the reads after it,
// and a later read locks the kept file without opening it again. In the
// site root, a read takes the kept file whatever comes to the name of the
// lock. Below it, a read takes the kept file only while the name of the
// lock in the directory of the page names it, and otherwise opens the
// entry at the name as a first read does. A read that gives no page lets
// the file go, and the next read opens the lock by its name again. No read
// gives a body with the response parts of another body.
lets_expect! {
    expect(support::runtime::run(move || reads_of_the_page(the_page, Before::AReadOfThePage, at, next))) as reads_of_a_page_under_a_lock_that_a_read_opened_before {
        let the_page = PageIn::TheSiteRoot;
        let at = AtTheLockName::TheFileOfTheLock;
        let next = Next::Nothing;
        to read_the_page_from_one_open_of_the_lock { equal(the_first_page_from_one_open()) }
        when a_publication_of_another_body_comes {
            let next = Next::AnotherBody;
            to holds_it_until_the_read_ends_then_read_its_page {
                equal(Ok(Reads { read: the_first_page(), publication: Publication::WaitedForTheRead, next_read: page(StatusCode::ACCEPTED, "second", "second-body"), lock_entries_opened: 1 }))
            }
        }
        when a_publication_of_the_same_body_comes {
            let next = Next::TheSameBody;
            to holds_it_until_the_read_ends_then_read_its_page {
                equal(Ok(Reads { read: the_first_page(), publication: Publication::WaitedForTheRead, next_read: page(StatusCode::ACCEPTED, "second", "first-body"), lock_entries_opened: 1 }))
            }
        }
        when the_file_of_the_lock_is_removed {
            let at = AtTheLockName::Nothing;
            to read_the_page_under_the_kept_file { equal(the_first_page_from_one_open()) }
            when a_publication_of_another_body_comes {
                let next = Next::AnotherBody;
                to find_the_pair_damaged_then_open_the_lock_again_and_read_its_page {
                    equal(Ok(Reads { read: Served::Damaged, publication: Publication::DoneWhileTheReadStood, next_read: page(StatusCode::ACCEPTED, "second", "second-body"), lock_entries_opened: 2 }))
                }
            }
            when a_publication_of_the_same_body_comes {
                let next = Next::TheSameBody;
                to read_the_body_with_the_parts_of_the_publication_under_the_kept_file {
                    equal(Ok(Reads { read: page(StatusCode::ACCEPTED, "second", "first-body"), publication: Publication::DoneWhileTheReadStood, next_read: page(StatusCode::ACCEPTED, "second", "first-body"), lock_entries_opened: 1 }))
                }
            }
        }
        when another_file_takes_the_name_of_the_lock {
            let at = AtTheLockName::AnotherFile;
            to read_the_page_under_the_kept_file { equal(the_first_page_from_one_open()) }
            when a_publication_of_another_body_comes {
                let next = Next::AnotherBody;
                to find_the_pair_damaged_then_open_the_lock_again_and_read_its_page {
                    equal(Ok(Reads { read: Served::Damaged, publication: Publication::DoneWhileTheReadStood, next_read: page(StatusCode::ACCEPTED, "second", "second-body"), lock_entries_opened: 2 }))
                }
            }
            when a_publication_of_the_same_body_comes {
                let next = Next::TheSameBody;
                to read_the_body_with_the_parts_of_the_publication_under_the_kept_file {
                    equal(Ok(Reads { read: page(StatusCode::ACCEPTED, "second", "first-body"), publication: Publication::DoneWhileTheReadStood, next_read: page(StatusCode::ACCEPTED, "second", "first-body"), lock_entries_opened: 1 }))
                }
            }
        }
        when a_symlink_to_a_file_takes_the_name_of_the_lock {
            let at = AtTheLockName::ASymlinkToAFile;
            to read_the_page_under_the_kept_file { equal(the_first_page_from_one_open()) }
            when a_publication_of_another_body_comes {
                let next = Next::AnotherBody;
                to fail_it_and_read_the_page_under_the_kept_file { equal(a_failed_publication_between_two_first_pages()) }
            }
            when a_publication_of_the_same_body_comes {
                let next = Next::TheSameBody;
                to fail_it_and_read_the_page_under_the_kept_file { equal(a_failed_publication_between_two_first_pages()) }
            }
        }
        when a_directory_takes_the_name_of_the_lock {
            let at = AtTheLockName::ADirectory;
            to read_the_page_under_the_kept_file { equal(the_first_page_from_one_open()) }
            when a_publication_of_another_body_comes {
                let next = Next::AnotherBody;
                to fail_it_and_read_the_page_under_the_kept_file { equal(a_failed_publication_between_two_first_pages()) }
            }
            when a_publication_of_the_same_body_comes {
                let next = Next::TheSameBody;
                to fail_it_and_read_the_page_under_the_kept_file { equal(a_failed_publication_between_two_first_pages()) }
            }
        }
        // The kept file keeps the access of its open; a publication finds
        // a lock that it cannot open, as in the cells of a symlink.
        when the_file_of_the_lock_loses_its_permissions {
            let at = AtTheLockName::TheFileWithoutPermissions;
            to read_the_page_under_the_kept_file { equal(the_first_page_from_one_open()) }
        }
        when the_page_is_below_the_site_root {
            let the_page = PageIn::Sub;
            to read_the_page_from_one_open_of_the_lock { equal(the_first_page_from_one_open()) }
            when a_publication_of_another_body_comes {
                let next = Next::AnotherBody;
                to holds_it_until_the_read_ends_then_read_its_page {
                    equal(Ok(Reads { read: the_first_page(), publication: Publication::WaitedForTheRead, next_read: page(StatusCode::ACCEPTED, "second", "second-body"), lock_entries_opened: 1 }))
                }
            }
            when a_publication_of_the_same_body_comes {
                let next = Next::TheSameBody;
                to holds_it_until_the_read_ends_then_read_its_page {
                    equal(Ok(Reads { read: the_first_page(), publication: Publication::WaitedForTheRead, next_read: page(StatusCode::ACCEPTED, "second", "first-body"), lock_entries_opened: 1 }))
                }
            }
            // A read without a lock holds no HTML under a lock for a
            // publication to come to; the reads without a lock that meet
            // a publication are specified above.
            when the_file_of_the_lock_is_removed {
                let at = AtTheLockName::Nothing;
                to read_the_page_without_a_lock { equal(the_first_page_from_one_open()) }
            }
            when another_file_takes_the_name_of_the_lock {
                let at = AtTheLockName::AnotherFile;
                to open_it_and_read_the_page_under_it { equal(Ok(both(the_first_page, 2))) }
                when a_publication_of_another_body_comes {
                    let next = Next::AnotherBody;
                    to holds_it_until_the_read_ends_then_read_its_page {
                        equal(Ok(Reads { read: the_first_page(), publication: Publication::WaitedForTheRead, next_read: page(StatusCode::ACCEPTED, "second", "second-body"), lock_entries_opened: 2 }))
                    }
                }
                when a_publication_of_the_same_body_comes {
                    let next = Next::TheSameBody;
                    to holds_it_until_the_read_ends_then_read_its_page {
                        equal(Ok(Reads { read: the_first_page(), publication: Publication::WaitedForTheRead, next_read: page(StatusCode::ACCEPTED, "second", "first-body"), lock_entries_opened: 2 }))
                    }
                }
            }
            // A read that fails holds no HTML for a publication to come to.
            when a_symlink_to_a_file_takes_the_name_of_the_lock {
                let at = AtTheLockName::ASymlinkToAFile;
                to fail_as_an_entry_that_is_not_a_regular_file { equal(Ok(both(invalid_data, 1))) }
            }
            when a_directory_takes_the_name_of_the_lock {
                let at = AtTheLockName::ADirectory;
                to fail_as_an_entry_that_is_not_a_regular_file { equal(Ok(both(invalid_data, 1))) }
            }
            when the_file_of_the_lock_loses_its_permissions {
                let at = AtTheLockName::TheFileWithoutPermissions;
                to read_the_page_under_the_kept_file { equal(the_first_page_from_one_open()) }
            }
        }
    }
}

/// How the directory `sub` of the page is replaced after a read of the
/// page.
#[derive(Clone, Copy)]
enum Replaced {
    /// `sub` is renamed away, and another directory is renamed to `sub`.
    ByRenames,
    /// `sub` is a symlink to a directory, and it is pointed at another
    /// directory.
    ThroughItsSymlink,
}

/// [`two_reads`] of the page `/sub/page`, stored with the status `201`,
/// `x-generation: first` and the body `first-body`, after a read of it,
/// once `sub` is `replaced` by another directory that holds the page with
/// the status `201`, `x-generation: other` and the body `other-body`, and
/// the file of its own lock.
async fn reads_after_the_directory_is_replaced(
    replaced: Replaced,
    next: Next,
) -> Result<Reads, String> {
    use crate::checkpoint::{Observed, watch};
    let root = TempRoot::new("replaced_directory_read");
    let options = options_of(&root);
    let sub = root.join("sub");
    publish_generation(&options, ROUTE, StatusCode::CREATED, "other", "other-body").await?;
    fs::rename(&sub, root.join("other")).unwrap();
    publish_generation(&options, ROUTE, StatusCode::CREATED, "first", "first-body").await?;
    if let Replaced::ThroughItsSymlink = replaced {
        fs::rename(&sub, root.join("first")).unwrap();
        std::os::unix::fs::symlink("first", &sub).unwrap();
    }
    let site = crate::fs_boundary::SiteRoot::existing(&root).map_err(|error| error.to_string())?;
    let opened = watch(Observed::LockEntryOpened, Key::address(site.directory()));
    let first = served_from(&site, PageIn::Sub);
    if first != the_first_page() {
        return Err(format!("the first read gave {first:?}"));
    }
    match replaced {
        Replaced::ByRenames => {
            fs::rename(&sub, root.join("gone")).unwrap();
            fs::rename(root.join("other"), &sub).unwrap();
        }
        Replaced::ThroughItsSymlink => {
            std::os::unix::fs::symlink("other", root.join("link")).unwrap();
            fs::rename(root.join("link"), &sub).unwrap();
        }
    }
    // A publisher who finds the file of the lock of the directory that
    // took the place of `sub` held says so.
    let (contended, mut found) = futures::channel::mpsc::unbounded();
    let _contention = contention_at(&sub.join(PUBLICATION_LOCK), &contended)
        .expect("the file of the lock of the other directory exists");
    two_reads(&site, &options, PageIn::Sub, next, &mut found, &opened).await
}

/// [`Reads`] that each give the page `other`, without a publication,
/// after two opens of the file of a lock.
fn the_other_page_from_two_opens() -> Result<Reads, String> {
    Ok(both(|| page(StatusCode::CREATED, "other", "other-body"), 2))
}

// A read below the site root takes the file of the lock that a read before
// it kept only while the name of the lock in the directory of the page
// names that file: once another directory takes the place of the
// directory of the page, a read opens the lock of that directory, and a
// publisher of the page waits for the read.
lets_expect! {
    expect(support::runtime::run(move || reads_after_the_directory_is_replaced(replaced, next))) as reads_of_a_page_whose_directory_is_replaced_after_a_read {
        let next = Next::Nothing;
        when the_directory_is_renamed_and_another_takes_its_name {
            let replaced = Replaced::ByRenames;
            to open_the_lock_of_the_other_and_read_its_page { equal(the_other_page_from_two_opens()) }
            when a_publication_of_another_body_comes {
                let next = Next::AnotherBody;
                to holds_it_until_the_read_ends_then_read_its_page {
                    equal(Ok(Reads { read: page(StatusCode::CREATED, "other", "other-body"), publication: Publication::WaitedForTheRead, next_read: page(StatusCode::ACCEPTED, "second", "second-body"), lock_entries_opened: 2 }))
                }
            }
        }
        when the_symlink_of_the_directory_is_pointed_at_another {
            let replaced = Replaced::ThroughItsSymlink;
            to open_the_lock_of_the_other_and_read_its_page { equal(the_other_page_from_two_opens()) }
            when a_publication_of_another_body_comes {
                let next = Next::AnotherBody;
                to holds_it_until_the_read_ends_then_read_its_page {
                    equal(Ok(Reads { read: page(StatusCode::CREATED, "other", "other-body"), publication: Publication::WaitedForTheRead, next_read: page(StatusCode::ACCEPTED, "second", "second-body"), lock_entries_opened: 2 }))
                }
            }
        }
    }
}

/// What two reads that held the HTML of the page at once and the publisher
/// who came between their ends gave.
#[derive(Debug, PartialEq)]
struct Round {
    /// What the read that went on first gave.
    first: Served,
    /// What the read that went on second gave.
    second: Served,
    /// Whether the publisher, who came after the first read ended, found
    /// the lock held by the second.
    publisher_waited_for_the_second: bool,
    /// How many times the two reads opened the file of a lock by its name.
    lock_entries_opened: u64,
}

/// Two rounds under one site root of the page `/sub/page`, stored with the
/// status `201`, `x-generation: first` and the body `first-body`. In a
/// round, two reads hold the HTML of the page under their locks at once;
/// the first goes on, then a publisher of the page comes, then the second
/// goes on. The publisher of the first round publishes `second` and
/// `second-body`, the one of the second round `third` and `third-body`.
async fn two_reads_at_once() -> Result<[Round; 2], String> {
    use crate::checkpoint::{Observed, watch};
    let root = TempRoot::new("two_held_reads");
    let options = options_of(&root);
    let path = root.join("sub").join("page.html");
    let lock = path.with_file_name(PUBLICATION_LOCK);
    publish_generation(&options, ROUTE, StatusCode::CREATED, "first", "first-body").await?;
    let site = crate::fs_boundary::SiteRoot::existing(&root).map_err(|error| error.to_string())?;
    let opened = watch(Observed::LockEntryOpened, Key::address(site.directory()));
    let key = Key::Path(path.canonicalize().unwrap());
    let mut rounds = Vec::new();
    for (generation, body) in [("second", "second-body"), ("third", "third-body")] {
        let before = opened.passes();
        let (mut first_pinned, first_held) = gate();
        let (mut second_pinned, second_held) = gate();
        let _first = arm_blocking(
            BlockingStep::LockedHtmlPinned,
            key.clone(),
            BlockingAction::Hold(first_held),
        );
        let _second = arm_blocking(
            BlockingStep::LockedHtmlPinned,
            key.clone(),
            BlockingAction::Hold(second_held),
        );
        let mut readers = Vec::new();
        for pinned in [&mut first_pinned, &mut second_pinned] {
            let reader = served_apart(&site, PageIn::Sub);
            let reached = Box::pin(pinned.reached("a read opens the HTML under its lock"));
            readers.push(match futures::future::select(reached, reader).await {
                futures::future::Either::Left(((), reader)) => reader,
                futures::future::Either::Right((read, _)) => {
                    return Err(format!("a read returned before its open: {read:?}"));
                }
            });
        }
        let second_reader = readers.pop().expect("two readers");
        let first_reader = readers.pop().expect("two readers");
        drop(first_pinned);
        let first = first_reader
            .await
            .map_err(|error| format!("the read task ended: {error}"))?;
        let (contended, found) = futures::channel::oneshot::channel();
        let _contention = crate::tests::lock_contention_at(
            &lock,
            BlockingAction::Run(Box::new(move || {
                let _ = contended.send(());
                Ok(())
            })),
        )
        .expect("the file of the lock of the directory of the page exists");
        let publisher = Box::pin(ntex::rt::spawn({
            let options = options.clone();
            async move {
                publish_generation(&options, ROUTE, StatusCode::ACCEPTED, generation, body).await
            }
        }));
        let earlier = support::runtime::within(
            "the publisher finds the lock held or ends",
            futures::future::select(found, publisher),
        )
        .await;
        drop(second_pinned);
        let (waited, published) = match earlier {
            futures::future::Either::Left((_, publisher)) => (true, publisher.await),
            futures::future::Either::Right((published, _)) => (false, published),
        };
        published
            .map_err(|error| format!("the publisher task ended: {error}"))?
            .map_err(|error| format!("the publication failed: {error}"))?;
        let second = second_reader
            .await
            .map_err(|error| format!("the read task ended: {error}"))?;
        rounds.push(Round {
            first,
            second,
            publisher_waited_for_the_second: waited,
            lock_entries_opened: opened.passes() - before,
        });
    }
    rounds
        .try_into()
        .map_err(|rounds: Vec<Round>| format!("{} rounds", rounds.len()))
}

// Each of two reads at once holds a lock of its own file of the lock: when
// one ends, the lock of the other still holds the publisher. Both files
// stay open for the next two reads.
lets_expect! {
    expect(support::runtime::run(two_reads_at_once)) as two_reads_of_a_page_at_once {
        to each_open_the_lock_once_and_each_hold_it_then_open_nothing {
            equal(Ok([
                Round { first: page(StatusCode::CREATED, "first", "first-body"), second: page(StatusCode::CREATED, "first", "first-body"), publisher_waited_for_the_second: true, lock_entries_opened: 2 },
                Round { first: page(StatusCode::ACCEPTED, "second", "second-body"), second: page(StatusCode::ACCEPTED, "second", "second-body"), publisher_waited_for_the_second: true, lock_entries_opened: 0 },
            ]))
        }
    }
}
