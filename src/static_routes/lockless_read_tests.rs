use super::*;
use lets_expect::*;
use ntex::http::header;
use std::{io::Read, os::unix::fs::MetadataExt};

#[derive(Debug)]
struct Observation {
    old_inode: u64,
    returned: Returned,
    published: Returned,
    writer_holds_exclusive_lock: bool,
    expected_body: String,
}

/// What a read of the page returns of one generation.
#[derive(Debug, PartialEq)]
struct Returned {
    inode: u64,
    body: String,
    validators: crate::representation::Validators,
    parts: Option<(Option<StatusCode>, HeaderFields)>,
}

/// The header fields of a record, sorted by name.
type HeaderFields = Vec<(String, Vec<u8>)>;

impl Returned {
    fn of((mut file, parts): (Representation, Option<ResponseParts>)) -> Self {
        let validators = file.validators().clone();
        let inode = file.file().metadata().unwrap().ino();
        let mut body = String::new();
        file.read_to_string(&mut body).unwrap();
        let parts = parts.map(|ResponseParts { status, headers }| {
            let mut headers = headers
                .iter()
                .map(|(name, value)| (name.as_str().to_owned(), value.as_bytes().to_vec()))
                .collect::<Vec<_>>();
            headers.sort();
            (status, headers)
        });
        Self {
            inode,
            body,
            validators,
            parts,
        }
    }
}

/// The step of a read without the lock at which the reader waits for the
/// first writer.
#[derive(Clone, Copy)]
enum Held {
    /// The reader found no lock and has not opened the HTML.
    BeforeTheHtml,
    /// The reader opened the HTML and has not opened the metadata.
    WithTheHtml,
}

impl Held {
    fn step(self) -> (crate::checkpoint::BlockingStep, &'static str) {
        match self {
            Self::BeforeTheHtml => (
                crate::checkpoint::BlockingStep::LocklessReadStarted,
                "the reader finds no lock",
            ),
            Self::WithTheHtml => (
                crate::checkpoint::BlockingStep::LocklessHtmlPinned,
                "the reader pins the HTML without the lock",
            ),
        }
    }
}

/// What the name of the page holds before the first writer publishes it.
#[derive(Clone, Copy)]
enum Stored {
    /// The pair of an earlier publication, with status 201, whose lock
    /// file is gone.
    PairWithoutLock,
    /// HTML without metadata.
    LegacyHtml,
}

async fn first_writer_during_read(
    held: Held,
    stored: Stored,
    changed_body: bool,
) -> Result<Observation, String> {
    let new_body = if changed_body {
        "new-body"
    } else {
        "same-body"
    };
    let root = crate::tests::support::root::TempRoot::new("static_first_writer");
    // The page lies below the site root, so the directory of its lock is not the site root.
    let route = "/sub/page";
    let path = root.join("sub").join("page.html");
    let options = LeptosOptions::builder()
        .output_name("static_first_writer")
        .site_root(root.to_string_lossy().into_owned())
        .build();
    match stored {
        Stored::PairWithoutLock => {
            let response = ResponseOptions::default();
            response.set_status(StatusCode::CREATED);
            response.insert_header(
                header::HeaderName::from_static("x-generation"),
                header::HeaderValue::from_static("old"),
            );
            publish(&options, Some(response), route, "same-body".into())
                .await
                .unwrap();
            fs::remove_file(path.with_file_name(PUBLICATION_LOCK)).unwrap();
        }
        Stored::LegacyHtml => {
            fs::create_dir(path.parent().unwrap()).unwrap();
            fs::write(&path, "same-body").unwrap();
        }
    }
    let old_inode = fs::metadata(&path).unwrap().ino();

    // Dropping a gate on a way out releases the reader or the writer.
    let (held_step, held_label) = held.step();
    let (mut pinned, held_at_pin) = crate::tests::support::gate::gate();
    let _pin = crate::checkpoint::arm_blocking(
        held_step,
        crate::checkpoint::Key::Path(path.canonicalize().unwrap()),
        crate::checkpoint::BlockingAction::Hold(held_at_pin),
    );
    let (validated_tx, validated_rx) = futures::channel::oneshot::channel();
    let _validation = crate::checkpoint::arm_blocking(
        crate::checkpoint::BlockingStep::LocklessSnapshotValidated,
        crate::checkpoint::Key::Path(path.canonicalize().unwrap()),
        crate::checkpoint::BlockingAction::Run(Box::new(move || {
            validated_tx
                .send(())
                .map_err(|_| io::Error::other("validation receiver ended"))
        })),
    );
    let (mut metadata, held_after_metadata) = crate::tests::support::gate::gate();
    let _publication = crate::checkpoint::arm_blocking(
        crate::checkpoint::BlockingStep::MetadataCommitted,
        crate::checkpoint::Key::Path(path.clone()),
        crate::checkpoint::BlockingAction::Hold(held_after_metadata),
    );
    let reader = ntex::rt::spawn_blocking({
        let root = root.clone();
        let path = path.clone();
        move || read_page(&root, &path)
    });
    let pin = Box::pin(pinned.reached(held_label));
    let reader = match futures::future::select(pin, Box::pin(reader)).await {
        futures::future::Either::Left(((), reader)) => reader,
        futures::future::Either::Right((result, _)) => {
            return Err(match result {
                Ok(Err(error)) => {
                    format!("initial read completed before first writer: {error}")
                }
                Ok(Ok(_)) => "initial read completed before first-writer gate".to_owned(),
                Err(error) => format!("initial read task failed: {error}"),
            });
        }
    };
    let writer_root = root.clone();
    let writer = ntex::rt::spawn(async move {
        let _root = writer_root;
        let response = ResponseOptions::default();
        response.set_status(StatusCode::ACCEPTED);
        response.insert_header(
            header::HeaderName::from_static("x-generation"),
            header::HeaderValue::from_static("new"),
        );
        publish(&options, Some(response), route, new_body.into()).await
    });
    let committed = Box::pin(metadata.reached("the writer commits its metadata"));
    let writer = match futures::future::select(committed, Box::pin(writer)).await {
        futures::future::Either::Left(((), writer)) => writer,
        futures::future::Either::Right((result, _)) => {
            return Err(match result {
                Ok(Err(error)) => format!("writer ended before metadata notification: {error}"),
                Ok(Ok(())) => "writer ended before metadata gate".to_owned(),
                Err(error) => {
                    format!("writer task ended before metadata notification: {error}")
                }
            });
        }
    };
    let dir =
        cap_std::fs::Dir::open_ambient_dir(path.parent().unwrap(), cap_std::ambient_authority())
            .unwrap();
    let lock = crate::fs_boundary::open_regular(&dir, Path::new(PUBLICATION_LOCK)).unwrap();
    let writer_holds_exclusive_lock = matches!(
        fs4::FileExt::try_lock_shared(&lock),
        Err(fs4::TryLockError::WouldBlock)
    );
    drop(lock);
    pinned.open();
    let reader = match futures::future::select(Box::pin(validated_rx), reader).await {
        futures::future::Either::Left((Ok(()), reader)) => reader,
        futures::future::Either::Left((Err(error), _)) => {
            return Err(format!("validation notification ended: {error}"));
        }
        futures::future::Either::Right((result, _)) => {
            return Err(match result {
                Ok(Err(error)) => {
                    format!("reader ended before validation notification: {error}")
                }
                Ok(Ok(_)) => "reader ended before validation gate".to_owned(),
                Err(error) => {
                    format!("reader task ended before validation notification: {error}")
                }
            });
        }
    };
    metadata.open();
    writer.await.unwrap().unwrap();
    let returned = Returned::of(
        reader
            .await
            .map_err(|error| error.to_string())?
            .map_err(|error| error.to_string())?,
    );
    let published = Returned::of(read_page(&root, &path).map_err(|error| error.to_string())?);
    Ok(Observation {
        old_inode,
        returned,
        published,
        writer_holds_exclusive_lock,
        expected_body: new_body.to_owned(),
    })
}

fn first_writer_result(
    held: Held,
    stored: Stored,
    changed_body: bool,
) -> Result<Observation, String> {
    crate::tests::support::runtime::run(move || {
        first_writer_during_read(held, stored, changed_body)
    })
}

fn be_one_published_generation(result: &Result<Observation, String>) -> AssertionResult {
    let actual = result.as_ref().map_err(|error| {
        AssertionError::new(vec![format!(
            "expected a complete snapshot after first writer, got {error}"
        )])
    })?;
    if actual.returned == actual.published
        && actual.returned.inode != actual.old_inode
        && actual.returned.body == actual.expected_body
        && actual.returned.parts
            == Some((
                Some(StatusCode::ACCEPTED),
                vec![("x-generation".to_owned(), b"new".to_vec())],
            ))
        && actual.writer_holds_exclusive_lock
    {
        Ok(())
    } else {
        Err(AssertionError::new(vec![format!(
            "expected the published generation with status 202 and x-generation: new under observed writer EX; actual {actual:?}"
        )]))
    }
}

// A read that found no publication lock and overlaps the first
// publication into the directory returns the HTML of one generation
// with the status, header fields and validators of that generation. The
// writer waits in every leaf between the rename of its metadata and that
// of its HTML.
lets_expect! {
    expect(first_writer_result(held, stored, changed_body)) as the_first_writer_during_a_lockless_read {
        let held = Held::WithTheHtml;
        let stored = Stored::PairWithoutLock;
        let changed_body = false;
        to returns_one_complete_published_generation { be_one_published_generation }
        when the_writer_changes_the_html_bytes {
            let changed_body = true;
            to retries_the_failed_snapshot_under_the_new_lock { be_one_published_generation }
        }
        when the_html_was_stored_without_metadata {
            let stored = Stored::LegacyHtml;
            to returns_one_complete_published_generation { be_one_published_generation }
            // Changed bytes over legacy HTML: the reader before the HTML
            // below, and the reader that took it for legacy in
            // `stored_specs`.
        }
        // A name without a file ends the read before it looks for the
        // lock.
    }

    // A reader held before it looks for the lock takes the lock of the
    // writer; one held after its first attempt sees no file of the
    // writer, and either whole generation is due.
    expect(first_writer_result(held, stored, changed_body)) as the_first_writer_before_a_lockless_read_opens_the_html {
        let held = Held::BeforeTheHtml;
        let stored = Stored::PairWithoutLock;
        let changed_body = false;
        to returns_one_complete_published_generation { be_one_published_generation }
        when the_writer_changes_the_html_bytes {
            let changed_body = true;
            to retries_the_failed_snapshot_under_the_new_lock { be_one_published_generation }
        }
        when the_html_was_stored_without_metadata {
            let stored = Stored::LegacyHtml;
            to returns_one_complete_published_generation { be_one_published_generation }
            when the_writer_changes_the_html_bytes {
                let changed_body = true;
                to retries_the_failed_snapshot_under_the_new_lock { be_one_published_generation }
            }
        }
    }
}
