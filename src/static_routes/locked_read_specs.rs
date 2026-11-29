//! The read of a stored page below the site root under the publication lock
//! of the directory of the page: which lock the read waits for, that a
//! publisher who comes between the opens of the HTML and of the metadata
//! record waits for the read, and that the second attempt of a read waits
//! for a publisher who holds the lock.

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
