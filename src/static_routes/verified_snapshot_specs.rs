//! The memory of verified pairs, by the stamps and the times that it is
//! given, and the response parts that it gives, by the parts that it
//! recorded; and the reads of a stored static page, the digest checks that
//! they make and the validators and the response parts that they give, by
//! who wrote the pair of the page, what changed it between two reads and
//! when the second read comes, and by the length of its HTML and whether
//! it changed before the first read.

use super::publication_fixture::{HeaderFields, parts_read};
use super::*;
use crate::tests::support::{self, root::TempRoot};
use lets_expect::*;

/// Who wrote the pair that the reads find.
#[derive(Clone, Copy)]
enum Writer {
    /// The publisher of this process, at the path that is read.
    ThisProcess,
    /// The publisher of this process under a [`StaticRoutePolicy`] of the
    /// site root, at the path that is read.
    ThisProcessUnderPolicy,
    /// The publisher of this process, at the path that is read, when the
    /// step that records the pair it renamed fails.
    ThisProcessFailingToRecord,
    /// The publisher of this process, under another site root that was
    /// then renamed to the root that is read, so that this process
    /// remembers no pair at the read path.
    MovedRoot,
}
#[derive(Clone, Copy)]
enum Change {
    None,
    RewriteInPlace,
    /// The metadata record of the pair is written again in place with the
    /// status `202` and one byte more.
    RewriteMetadataInPlace,
    /// The metadata record of the pair is given another time of
    /// modification; its bytes stay.
    RetimeMetadata,
    Republish,
}
/// When a read of the pair comes.
#[derive(Clone, Copy)]
enum Moment {
    /// At the modification time of the HTML file of the pair.
    Written,
    /// An hour after the modification time of the HTML file of the pair.
    AnHourLater,
}
/// The digest checks of two reads of a page, and the status that the second
/// read gives or the kind of its error.
#[derive(Debug, PartialEq)]
struct StatusOfTheSecondRead {
    /// The digest checks of the first read.
    first_checks: u64,
    /// The digest checks of the second read.
    second_checks: u64,
    /// The status that the second read gives, or the kind of its error.
    status: Result<Option<StatusCode>, io::ErrorKind>,
}
/// The digest checks of two reads of a page, and the response parts that
/// the second read gives or the kind of its error.
#[derive(Debug, PartialEq)]
struct PartsOfTheSecondRead {
    /// The digest checks of the first read.
    first_checks: u64,
    /// The digest checks of the second read.
    second_checks: u64,
    /// The response parts that the second read gives, or the kind of its
    /// error.
    parts: Result<PartsRead, io::ErrorKind>,
}
/// The digest checks of two reads of a page, and whether the second read
/// gives the validators of the first.
#[derive(Debug, PartialEq)]
struct ValidatorsOfTheSecondRead {
    /// The digest checks of the first read.
    first_checks: u64,
    /// The digest checks of the second read.
    second_checks: u64,
    /// Whether the second read gives the validators of the first.
    same_as_the_first: bool,
}
/// What a read gives of the response parts of the page, as [`parts_read`]
/// gives it.
type PartsRead = Option<(Option<StatusCode>, HeaderFields)>;
/// What two reads of a page gave.
struct Reads {
    /// The digest checks of the first read.
    first_checks: u64,
    /// The digest checks of the second read.
    second_checks: u64,
    /// The validators that the first read gives.
    first: crate::representation::Validators,
    /// The validators and the response parts that the second read gives, or
    /// the kind of its error.
    second: Result<(crate::representation::Validators, PartsRead), io::ErrorKind>,
}
/// Publishes `html` as the page `/page` of `root` with `status`, the
/// header field `x-generation: {generation}` and the values `b=2` and `a=1`
/// of `set-cookie`, in this order.
async fn publish_page(
    root: &Path,
    policy: Option<StaticRoutePolicy>,
    status: StatusCode,
    generation: &'static str,
    html: &str,
) -> Result<(), String> {
    let options = LeptosOptions::builder()
        .output_name("verified_snapshot")
        .site_root(root.to_string_lossy().into_owned())
        .build();
    let response = ResponseOptions::default();
    response.set_status(status);
    response.insert_header(
        ntex::http::header::HeaderName::from_static("x-generation"),
        ntex::http::header::HeaderValue::from_static(generation),
    );
    response.append_header(
        ntex::http::header::SET_COOKIE,
        ntex::http::header::HeaderValue::from_static("b=2"),
    );
    response.append_header(
        ntex::http::header::SET_COOKIE,
        ntex::http::header::HeaderValue::from_static("a=1"),
    );
    write_at_site_root(
        &options,
        Some(response),
        "/page".into(),
        html.into(),
        policy,
        None,
    )
    .await
    .map_err(|error| error.to_string())
}
/// The moment of a read of the page at `path` that comes at `moment`.
fn moment_of(path: &Path, moment: Moment) -> std::time::SystemTime {
    let written = fs::metadata(path).unwrap().modified().unwrap();
    match moment {
        Moment::Written => written,
        Moment::AnHourLater => written + std::time::Duration::from_secs(3600),
    }
}
/// Two reads of the page that `writer` wrote, with `change` between them,
/// the second at `second`; the error of the first publication when it
/// failed.
async fn read_twice(writer: Writer, change: Change, second: Moment) -> Result<Reads, String> {
    let temp = TempRoot::new("verified_snapshot");
    let root = temp.join("site");
    let policy = match writer {
        Writer::ThisProcessUnderPolicy => Some(
            StaticRoutePolicy::open(&root, StaticStorageLimits::new(), StaticWorkLimits::new())
                .await
                .unwrap(),
        ),
        Writer::ThisProcess | Writer::ThisProcessFailingToRecord | Writer::MovedRoot => None,
    };
    let published = match writer {
        Writer::ThisProcess
        | Writer::ThisProcessUnderPolicy
        | Writer::ThisProcessFailingToRecord => root.clone(),
        Writer::MovedRoot => temp.join("published"),
    };
    let _failing = matches!(writer, Writer::ThisProcessFailingToRecord).then(|| {
        crate::checkpoint::arm_blocking(
            crate::checkpoint::BlockingStep::PairRecording,
            crate::checkpoint::Key::path(&published.join("page.html")),
            crate::checkpoint::BlockingAction::Fail(io::ErrorKind::PermissionDenied),
        )
    });
    publish_page(
        &published,
        policy.clone(),
        StatusCode::CREATED,
        "first",
        "same-length-body",
    )
    .await?;
    if published != root {
        fs::rename(&published, &root).unwrap();
    }
    let path = root.join("page.html");
    let canonical = path.canonicalize().unwrap();
    let digests = crate::checkpoint::watch(
        crate::checkpoint::Observed::DigestVerified,
        crate::checkpoint::Key::path(&canonical),
    );
    let first = read_page_at(&root, &path, moment_of(&path, Moment::Written))
        .unwrap()
        .0
        .validators()
        .clone();
    let first_checks = digests.passes();
    match change {
        Change::None => {}
        Change::RewriteInPlace => fs::write(&path, "SAME-LENGTH-BODY").unwrap(),
        Change::RewriteMetadataInPlace => {
            let record_path = root.join(metadata_name(Path::new("page.html")));
            let mut record: serde_json::Value =
                serde_json::from_slice(&fs::read(&record_path).unwrap()).unwrap();
            record[2] = 202.into();
            let mut record = serde_json::to_vec(&record).unwrap();
            record.push(b' ');
            fs::write(&record_path, record).unwrap();
        }
        Change::RetimeMetadata => {
            fs::File::options()
                .write(true)
                .open(root.join(metadata_name(Path::new("page.html"))))
                .unwrap()
                .set_times(fs::FileTimes::new().set_modified(
                    std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000),
                ))
                .unwrap();
        }
        Change::Republish => {
            publish_page(
                &root,
                policy,
                StatusCode::ACCEPTED,
                "second",
                "another-body",
            )
            .await
            .unwrap();
        }
    }
    let second = read_page_at(&root, &path, moment_of(&path, second))
        .map(|(representation, parts)| (representation.validators().clone(), parts_read(parts)))
        .map_err(|error| error.kind());
    Ok(Reads {
        first_checks,
        second_checks: digests.passes() - first_checks,
        first,
        second,
    })
}
/// The digest checks of the two reads of [`read_twice`] and the status that
/// the second read gives or the kind of its error; the error of the first
/// publication when it failed.
async fn repeated_reads(
    writer: Writer,
    change: Change,
    second: Moment,
) -> Result<StatusOfTheSecondRead, String> {
    let reads = read_twice(writer, change, second).await?;
    Ok(StatusOfTheSecondRead {
        first_checks: reads.first_checks,
        second_checks: reads.second_checks,
        status: reads
            .second
            .map(|(_, parts)| parts.and_then(|(status, _)| status)),
    })
}
/// The digest checks of the two reads of [`read_twice`] and the response
/// parts that the second read gives or the kind of its error.
async fn repeated_parts(
    writer: Writer,
    change: Change,
    second: Moment,
) -> Result<PartsOfTheSecondRead, String> {
    let reads = read_twice(writer, change, second).await?;
    Ok(PartsOfTheSecondRead {
        first_checks: reads.first_checks,
        second_checks: reads.second_checks,
        parts: reads.second.map(|(_, parts)| parts),
    })
}

/// The digest checks of the two reads of [`read_twice`], both at
/// [`Moment::Written`], and whether the second read gives the validators of
/// the first.
async fn repeated_validators(
    writer: Writer,
    change: Change,
) -> Result<ValidatorsOfTheSecondRead, String> {
    let reads = read_twice(writer, change, Moment::Written).await?;
    Ok(ValidatorsOfTheSecondRead {
        first_checks: reads.first_checks,
        second_checks: reads.second_checks,
        same_as_the_first: reads
            .second
            .is_ok_and(|(validators, _)| validators == reads.first),
    })
}
/// What becomes of a published page before its first read.
#[derive(Clone, Copy)]
enum Damage {
    /// The page stays as it was published.
    None,
    /// The last byte of the HTML is replaced in place by another byte; its
    /// length and its metadata record stay.
    LastByte,
}
/// The digest checks of one read, at [`Moment::Written`], of the page whose
/// HTML is `length` bytes, published with the status `201` under another
/// site root that was then renamed to the root that is read and then
/// changed as `damage` says, and the status that the read gives or the
/// kind of its error; the error of the publication when it failed.
async fn first_read(
    length: usize,
    damage: Damage,
) -> Result<(u64, Result<Option<StatusCode>, io::ErrorKind>), String> {
    let temp = TempRoot::new("verified_snapshot_length");
    let root = temp.join("site");
    let published = temp.join("published");
    publish_page(
        &published,
        None,
        StatusCode::CREATED,
        "first",
        &"x".repeat(length),
    )
    .await?;
    fs::rename(&published, &root).unwrap();
    let path = root.join("page.html");
    if let Damage::LastByte = damage {
        use std::io::{Seek, Write};
        let mut file = fs::OpenOptions::new().write(true).open(&path).unwrap();
        file.seek(io::SeekFrom::End(-1)).unwrap();
        file.write_all(b"y").unwrap();
    }
    let canonical = path.canonicalize().unwrap();
    let digests = crate::checkpoint::watch(
        crate::checkpoint::Observed::DigestVerified,
        crate::checkpoint::Key::path(&canonical),
    );
    let read = read_page_at(&root, &path, moment_of(&path, Moment::Written))
        .map(|(_, parts)| parts.and_then(|parts| parts.status))
        .map_err(|error| error.kind());
    Ok((digests.passes(), read))
}
lets_expect! {
    expect(support::runtime::run(move || first_read(length, damage))) as the_first_read_of_a_page_that_this_process_does_not_remember {
        let length = 1;
        let damage = Damage::None;
        to verifies_the_whole_page { equal(Ok((1, Ok(Some(StatusCode::CREATED))))) }
        when its_last_byte_changes_in_place { let damage = Damage::LastByte; to rejects_the_torn_pair { equal(Ok((1, Err(io::ErrorKind::InvalidData)))) } }
        when the_page_is_empty {
            // An empty page has no byte that can change without changing its length.
            let length = 0;
            to verifies_the_whole_page { equal(Ok((1, Ok(Some(StatusCode::CREATED))))) }
        }
        when the_page_is_one_byte_shorter_than_a_read_block {
            let length = DIGEST_BLOCK - 1;
            to verifies_the_whole_page { equal(Ok((1, Ok(Some(StatusCode::CREATED))))) }
            when its_last_byte_changes_in_place { let damage = Damage::LastByte; to rejects_the_torn_pair { equal(Ok((1, Err(io::ErrorKind::InvalidData)))) } }
        }
        when the_page_fills_one_read_block {
            let length = DIGEST_BLOCK;
            to verifies_the_whole_page { equal(Ok((1, Ok(Some(StatusCode::CREATED))))) }
            when its_last_byte_changes_in_place { let damage = Damage::LastByte; to rejects_the_torn_pair { equal(Ok((1, Err(io::ErrorKind::InvalidData)))) } }
        }
        when the_page_is_one_byte_longer_than_a_read_block {
            let length = DIGEST_BLOCK + 1;
            to verifies_the_whole_page { equal(Ok((1, Ok(Some(StatusCode::CREATED))))) }
            when its_last_byte_changes_in_place { let damage = Damage::LastByte; to rejects_the_torn_pair { equal(Ok((1, Err(io::ErrorKind::InvalidData)))) } }
        }
        when the_page_spans_more_than_four_read_blocks {
            let length = 4 * DIGEST_BLOCK + 1;
            to verifies_the_whole_page { equal(Ok((1, Ok(Some(StatusCode::CREATED))))) }
            when its_last_byte_changes_in_place { let damage = Damage::LastByte; to rejects_the_torn_pair { equal(Ok((1, Err(io::ErrorKind::InvalidData)))) } }
        }
    }
}
lets_expect! {
    expect(support::runtime::run(move || repeated_reads(writer, change, second))) as the_repeated_static_read {
        let writer = Writer::ThisProcess;
        let change = Change::None;
        let second = Moment::Written;
        when the_publisher_of_this_process_wrote_the_pair_at_the_read_path {
            to reads_it_without_hashing_the_body { equal(Ok(StatusOfTheSecondRead { first_checks: 0, second_checks: 0, status: Ok(Some(StatusCode::CREATED)) })) }
            when the_html_bytes_change_in_place {
                let change = Change::RewriteInPlace;
                when the_second_read_comes_an_hour_later {
                    let second = Moment::AnHourLater;
                    to verifies_again_and_rejects_the_torn_pair { equal(Ok(StatusOfTheSecondRead { first_checks: 0, second_checks: 1, status: Err(io::ErrorKind::InvalidData) })) }
                }
            }
            when only_the_metadata_record_changes_in_place {
                let change = Change::RewriteMetadataInPlace;
                to verifies_again_and_gives_the_new_status { equal(Ok(StatusOfTheSecondRead { first_checks: 0, second_checks: 1, status: Ok(Some(StatusCode::ACCEPTED)) })) }
            }
            when the_pair_is_republished {
                let change = Change::Republish;
                to reads_the_new_pair_without_hashing_its_body { equal(Ok(StatusOfTheSecondRead { first_checks: 0, second_checks: 0, status: Ok(Some(StatusCode::ACCEPTED)) })) }
            }
        }
        when the_publisher_of_this_process_wrote_the_pair_under_a_policy {
            let writer = Writer::ThisProcessUnderPolicy;
            to reads_it_without_hashing_the_body { equal(Ok(StatusOfTheSecondRead { first_checks: 0, second_checks: 0, status: Ok(Some(StatusCode::CREATED)) })) }
            when the_html_bytes_change_in_place {
                let change = Change::RewriteInPlace;
                when the_second_read_comes_an_hour_later {
                    let second = Moment::AnHourLater;
                    to verifies_again_and_rejects_the_torn_pair { equal(Ok(StatusOfTheSecondRead { first_checks: 0, second_checks: 1, status: Err(io::ErrorKind::InvalidData) })) }
                }
            }
            when only_the_metadata_record_changes_in_place {
                let change = Change::RewriteMetadataInPlace;
                to verifies_again_and_gives_the_new_status { equal(Ok(StatusOfTheSecondRead { first_checks: 0, second_checks: 1, status: Ok(Some(StatusCode::ACCEPTED)) })) }
            }
            when the_pair_is_republished {
                let change = Change::Republish;
                to reads_the_new_pair_without_hashing_its_body { equal(Ok(StatusOfTheSecondRead { first_checks: 0, second_checks: 0, status: Ok(Some(StatusCode::ACCEPTED)) })) }
            }
        }
        // A first publication that could not record the pair leaves no entry
        // at the read path, as the renamed root does, and the failure armed
        // for it is taken by that one publication; the changes between the
        // reads are varied under the renamed root.
        when the_publisher_of_this_process_could_not_record_the_pair {
            let writer = Writer::ThisProcessFailingToRecord;
            to publishes_it_and_verifies_it_once_on_the_first_read { equal(Ok(StatusOfTheSecondRead { first_checks: 1, second_checks: 0, status: Ok(Some(StatusCode::CREATED)) })) }
        }
        when the_site_root_was_renamed_after_publication {
            let writer = Writer::MovedRoot;
            to verifies_the_pair_once_and_reuses_it { equal(Ok(StatusOfTheSecondRead { first_checks: 1, second_checks: 0, status: Ok(Some(StatusCode::CREATED)) })) }
            when the_second_read_comes_an_hour_later {
                let second = Moment::AnHourLater;
                to verifies_the_pair_again { equal(Ok(StatusOfTheSecondRead { first_checks: 1, second_checks: 1, status: Ok(Some(StatusCode::CREATED)) })) }
            }
            when the_html_bytes_change_in_place {
                let change = Change::RewriteInPlace;
                when the_second_read_comes_an_hour_later {
                    let second = Moment::AnHourLater;
                    to verifies_again_and_rejects_the_torn_pair { equal(Ok(StatusOfTheSecondRead { first_checks: 1, second_checks: 1, status: Err(io::ErrorKind::InvalidData) })) }
                }
            }
            when only_the_metadata_record_changes_in_place {
                let change = Change::RewriteMetadataInPlace;
                to verifies_again_and_gives_the_new_status { equal(Ok(StatusOfTheSecondRead { first_checks: 1, second_checks: 1, status: Ok(Some(StatusCode::ACCEPTED)) })) }
            }
            when the_pair_is_republished {
                let change = Change::Republish;
                to reads_the_new_pair_without_hashing_its_body { equal(Ok(StatusOfTheSecondRead { first_checks: 1, second_checks: 0, status: Ok(Some(StatusCode::ACCEPTED)) })) }
            }
        }
    }
}
lets_expect! {
    expect(support::runtime::run(move || repeated_validators(writer, change))) as the_validators_of_the_repeated_static_read {
        let writer = Writer::ThisProcess;
        let change = Change::None;
        when the_publisher_of_this_process_wrote_the_pair_at_the_read_path {
            to gives_from_the_memory_those_of_the_first_read { equal(Ok(ValidatorsOfTheSecondRead { first_checks: 0, second_checks: 0, same_as_the_first: true })) }
            when only_the_time_of_the_metadata_record_changes {
                let change = Change::RetimeMetadata;
                to verifies_again_and_gives_those_that_the_memory_gave_the_first_read { equal(Ok(ValidatorsOfTheSecondRead { first_checks: 0, second_checks: 1, same_as_the_first: true })) }
            }
        }
        when the_publisher_of_this_process_wrote_the_pair_under_a_policy {
            let writer = Writer::ThisProcessUnderPolicy;
            to gives_from_the_memory_those_of_the_first_read { equal(Ok(ValidatorsOfTheSecondRead { first_checks: 0, second_checks: 0, same_as_the_first: true })) }
            when only_the_time_of_the_metadata_record_changes {
                let change = Change::RetimeMetadata;
                to verifies_again_and_gives_those_that_the_memory_gave_the_first_read { equal(Ok(ValidatorsOfTheSecondRead { first_checks: 0, second_checks: 1, same_as_the_first: true })) }
            }
        }
        when the_publisher_of_this_process_could_not_record_the_pair {
            let writer = Writer::ThisProcessFailingToRecord;
            to gives_from_the_memory_those_of_the_verified_first_read { equal(Ok(ValidatorsOfTheSecondRead { first_checks: 1, second_checks: 0, same_as_the_first: true })) }
        }
        when the_site_root_was_renamed_after_publication {
            let writer = Writer::MovedRoot;
            to gives_from_the_memory_those_of_the_verified_first_read { equal(Ok(ValidatorsOfTheSecondRead { first_checks: 1, second_checks: 0, same_as_the_first: true })) }
            when only_the_time_of_the_metadata_record_changes {
                let change = Change::RetimeMetadata;
                to verifies_again_and_gives_those_of_the_first_read { equal(Ok(ValidatorsOfTheSecondRead { first_checks: 1, second_checks: 1, same_as_the_first: true })) }
            }
        }
    }
}
// The second read gives the parts from the memory when it makes no digest
// check: those that the publisher recorded, or those that the first read
// recorded under the renamed root; and after its check, those of the
// record. The other changes between the reads give the parts of the
// record through the same branches.
lets_expect! {
    expect(support::runtime::run(move || repeated_parts(writer, change, second))) as the_parts_of_the_repeated_static_read {
        let writer = Writer::ThisProcess;
        let change = Change::None;
        let second = Moment::Written;
        when the_publisher_of_this_process_wrote_the_pair_at_the_read_path {
            to gives_from_the_memory_the_parts_that_the_publisher_recorded { equal(Ok(PartsOfTheSecondRead { first_checks: 0, second_checks: 0, parts: Ok(Some((Some(StatusCode::CREATED), fields_of("first")))) })) }
            when the_pair_is_republished {
                let change = Change::Republish;
                to gives_from_the_memory_the_parts_of_the_new_pair {
                    equal(Ok(PartsOfTheSecondRead { first_checks: 0, second_checks: 0, parts: Ok(Some((Some(StatusCode::ACCEPTED), fields_of("second")))) }))
                }
            }
        }
        when the_site_root_was_renamed_after_publication {
            let writer = Writer::MovedRoot;
            to gives_from_the_memory_the_parts_that_the_first_read_recorded { equal(Ok(PartsOfTheSecondRead { first_checks: 1, second_checks: 0, parts: Ok(Some((Some(StatusCode::CREATED), fields_of("first")))) })) }
            when the_second_read_comes_an_hour_later {
                let second = Moment::AnHourLater;
                to gives_the_parts_of_the_verified_record { equal(Ok(PartsOfTheSecondRead { first_checks: 1, second_checks: 1, parts: Ok(Some((Some(StatusCode::CREATED), fields_of("first")))) })) }
            }
        }
    }
}

/// The moment from which the times of the pair of the memory specification
/// are counted.
fn epoch() -> std::time::SystemTime {
    std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000)
}
/// `seconds` and `nanos` after [`epoch`].
fn after(seconds: u64, nanos: u32) -> std::time::SystemTime {
    epoch() + std::time::Duration::new(seconds, nanos)
}
/// `seconds` before [`epoch`].
fn before(seconds: u64) -> std::time::SystemTime {
    epoch() - std::time::Duration::from_secs(seconds)
}
/// Which time of the two stamps of the pair is the latest, at [`epoch`];
/// every other time of the stamps is earlier.
#[derive(Clone, Copy)]
enum Latest {
    HtmlChanged,
    HtmlModified,
    MetadataChanged,
    MetadataModified,
}
/// The file of the pair that something is said of.
#[derive(Clone, Copy)]
enum File {
    Html,
    Metadata,
}
/// A part of a stamp.
#[derive(Clone, Copy)]
enum Part {
    Object,
    Length,
    Modified,
    Changed,
}
/// The stamps of the pair.
#[derive(Clone, Copy)]
enum Pair {
    /// With a device and an inode for each file, and each time.
    Timed(Latest),
    /// Without a device and an inode, as on a platform that has none.
    WithoutObjects,
    /// With a device and an inode for each file, and the HTML file with
    /// only one of its times, the latest of the pair, at [`epoch`].
    HtmlWithOnly(Time),
    /// With a device and an inode for each file, and without either time
    /// for the files named.
    Untimed(Untimed),
}
/// A time of a stamp.
#[derive(Clone, Copy)]
enum Time {
    Modified,
    Changed,
}
/// The files of the pair that have no time.
#[derive(Clone, Copy)]
enum Untimed {
    Html,
    Metadata,
    Both,
}
/// What the memory records, in order.
#[derive(Clone, Copy)]
enum Record {
    /// The pair at the read path, at a moment.
    Pair(std::time::SystemTime),
    /// This many pairs at other paths, after the latest time of their
    /// stamps by an hour.
    Others(usize),
}
/// The stamps of the HTML file and of the metadata record of `pair`.
fn stamps(pair: Pair) -> (verified::Stamp, verified::Stamp) {
    let stamp = |object, length, modified, changed| verified::Stamp {
        object,
        length,
        modified: Some(modified),
        changed: Some(changed),
    };
    let (html_modified, html_changed, metadata_modified, metadata_changed) = match pair {
        Pair::Timed(Latest::HtmlChanged)
        | Pair::WithoutObjects
        | Pair::HtmlWithOnly(Time::Changed)
        | Pair::Untimed(_) => (before(5), epoch(), before(5), before(1)),
        Pair::Timed(Latest::HtmlModified) | Pair::HtmlWithOnly(Time::Modified) => {
            (epoch(), before(10), before(5), before(1))
        }
        Pair::Timed(Latest::MetadataChanged) => (before(5), before(1), before(5), epoch()),
        Pair::Timed(Latest::MetadataModified) => (before(5), before(1), epoch(), before(10)),
    };
    let mut html = stamp(
        crate::platform::object_of(1, 10),
        16,
        html_modified,
        html_changed,
    );
    let mut metadata = stamp(
        crate::platform::object_of(1, 11),
        64,
        metadata_modified,
        metadata_changed,
    );
    match pair {
        Pair::Timed(_) => {}
        Pair::WithoutObjects => {
            html.object = None;
            metadata.object = None;
        }
        Pair::HtmlWithOnly(Time::Modified) => html.changed = None,
        Pair::HtmlWithOnly(Time::Changed) => html.modified = None,
        Pair::Untimed(Untimed::Html) => {
            html.modified = None;
            html.changed = None;
        }
        Pair::Untimed(Untimed::Metadata) => {
            metadata.modified = None;
            metadata.changed = None;
        }
        Pair::Untimed(Untimed::Both) => {
            html.modified = None;
            html.changed = None;
            metadata.modified = None;
            metadata.changed = None;
        }
    }
    (html, metadata)
}
/// `stamp` with `part` different.
fn differing(mut stamp: verified::Stamp, part: Part) -> verified::Stamp {
    match part {
        Part::Object => stamp.object = crate::platform::object_of(1, 99),
        Part::Length => stamp.length += 1,
        Part::Modified => stamp.modified = Some(after(0, 1)),
        Part::Changed => stamp.changed = Some(after(0, 1)),
    }
    stamp
}
/// The response parts that the memory specification records: the status
/// `201` when `status` holds, the header field `x-generation: first` and the
/// values `b=2` and `a=1` of `set-cookie`, in this order.
fn recorded_parts(status: bool) -> ResponseParts {
    let mut parts = ResponseParts {
        status: status.then_some(StatusCode::CREATED),
        ..Default::default()
    };
    parts.headers.insert(
        ntex::http::header::HeaderName::from_static("x-generation"),
        ntex::http::header::HeaderValue::from_static("first"),
    );
    parts.headers.append(
        ntex::http::header::SET_COOKIE,
        ntex::http::header::HeaderValue::from_static("b=2"),
    );
    parts.headers.append(
        ntex::http::header::SET_COOKIE,
        ntex::http::header::HeaderValue::from_static("a=1"),
    );
    parts
}

/// The header fields that [`publish_page`] and [`recorded_parts`] set for
/// `generation`, as [`parts_read`] gives them.
fn fields_of(generation: &str) -> HeaderFields {
    HeaderFields::from([
        (
            "x-generation".to_owned(),
            vec![generation.as_bytes().to_vec()],
        ),
        (
            "set-cookie".to_owned(),
            vec![b"b=2".to_vec(), b"a=1".to_vec()],
        ),
    ])
}
/// The status of the parts that a read of `pair` at `read` takes from a
/// memory that recorded `records` with [`recorded_parts`] with a status, in
/// which `found` differs from the pair when it names a file and a part, and
/// the number of pairs that the memory holds after.
fn memory_answer(
    pair: Pair,
    records: &[Record],
    found: Option<(File, Part)>,
    read: std::time::SystemTime,
) -> (Option<StatusCode>, usize) {
    let (answer, len) = remembered(pair, records, found, read, &recorded_parts(true));
    (answer.and_then(|(parts, _)| parts.status), len)
}
/// What a read of `pair` at `read` takes from a memory that recorded
/// `records` with `parts`, in which `found` differs from the pair when it
/// names a file and a part, and the number of pairs that the memory holds
/// after.
fn remembered(
    pair: Pair,
    records: &[Record],
    found: Option<(File, Part)>,
    read: std::time::SystemTime,
    parts: &ResponseParts,
) -> (Option<(ResponseParts, RecordTag)>, usize) {
    let path = Path::new("/site/page.html");
    let mut memo = verified::Memo::default();
    let (html, metadata) = stamps(pair);
    let tag = RecordTag::of(b"record");
    for record in records {
        match *record {
            Record::Pair(at) => {
                memo.remember(path, html.clone(), metadata.clone(), parts, &tag, at);
            }
            Record::Others(count) => {
                for index in 0..count {
                    memo.remember(
                        &PathBuf::from(format!("/site/other-{index}.html")),
                        html.clone(),
                        metadata.clone(),
                        parts,
                        &tag,
                        after(3600, 0),
                    );
                }
            }
        }
    }
    let (html, metadata) = match found {
        None => (html, metadata),
        Some((File::Html, part)) => (differing(html, part), metadata),
        Some((File::Metadata, part)) => (html, differing(metadata, part)),
    };
    let answer = memo.lookup(path, &html, &metadata, read);
    (answer, memo.len())
}
/// What the memory specification records at the read path.
#[derive(Clone, Copy)]
enum Recorded {
    /// [`recorded_parts`] with a status.
    PartsWithAStatus,
    /// [`recorded_parts`] without a status.
    PartsWithoutAStatus,
    /// Nothing.
    Nothing,
}
/// The response parts that a read of the pair within two seconds after its
/// latest time takes from a memory that recorded `recorded` one second
/// after that time, as [`parts_read`] gives them.
fn parts_remembered(recorded: Recorded) -> PartsRead {
    let pair = Pair::Timed(Latest::HtmlChanged);
    let (records, status) = match recorded {
        Recorded::PartsWithAStatus => (vec![Record::Pair(after(1, 0))], true),
        Recorded::PartsWithoutAStatus => (vec![Record::Pair(after(1, 0))], false),
        Recorded::Nothing => (vec![], true),
    };
    let (answer, _) = remembered(
        pair,
        &records,
        None,
        after(1, 500_000_000),
        &recorded_parts(status),
    );
    parts_read(answer.map(|(parts, _)| parts))
}
// What the memory gives does not depend on the stamps and the times that
// decide whether it gives anything, so the moments are not varied here.
lets_expect! {
    expect(parts_remembered(recorded)) as the_parts_of_the_verified_pair {
        let recorded = Recorded::PartsWithAStatus;
        to gives_the_status_and_the_header_fields_that_it_recorded {
            equal(Some((Some(StatusCode::CREATED), fields_of("first"))))
        }
        when the_recorded_parts_have_no_status {
            let recorded = Recorded::PartsWithoutAStatus;
            to gives_the_header_fields_without_a_status {
                equal(Some((None, fields_of("first"))))
            }
        }
        when nothing_is_recorded_at_the_path {
            let recorded = Recorded::Nothing;
            to gives_no_parts { equal(None) }
        }
    }
}
lets_expect! {
    expect(memory_answer(pair, &records, found, read)) as the_verified_pair {
        let pair = Pair::Timed(Latest::HtmlChanged);
        let records = vec![Record::Pair(after(1, 0))];
        let found = None;
        let read = after(1, 500_000_000);
        when nothing_is_recorded_at_the_path {
            let records = vec![];
            to gives_nothing { equal((None, 0)) }
        }
        when the_pair_was_recorded_within_two_seconds_after_its_latest_time {
            to answers_a_read_within_those_two_seconds { equal((Some(StatusCode::CREATED), 1)) }
            when the_read_comes_just_before_the_two_seconds_end {
                let read = after(1, 999_999_999);
                to answers_it { equal((Some(StatusCode::CREATED), 1)) }
            }
            when the_read_comes_when_the_two_seconds_end {
                let read = after(2, 0);
                to gives_nothing { equal((None, 1)) }
            }
            when the_read_comes_an_hour_later {
                let read = after(3600, 0);
                to gives_nothing { equal((None, 1)) }
            }
            when the_read_comes_before_the_latest_time {
                let read = before(3600);
                to answers_it { equal((Some(StatusCode::CREATED), 1)) }
            }
            when the_pair_was_recorded_again_after_those_two_seconds {
                let records = vec![Record::Pair(after(1, 0)), Record::Pair(after(3, 0))];
                let read = after(3600, 0);
                to answers_a_read_an_hour_later { equal((Some(StatusCode::CREATED), 1)) }
            }
            when the_latest_time_is_the_modification_of_the_html {
                let pair = Pair::Timed(Latest::HtmlModified);
                to answers_a_read_within_those_two_seconds { equal((Some(StatusCode::CREATED), 1)) }
                when the_read_comes_an_hour_later {
                    let read = after(3600, 0);
                    to gives_nothing { equal((None, 1)) }
                }
            }
            when the_html_file_has_only_its_modification_time {
                let pair = Pair::HtmlWithOnly(Time::Modified);
                to answers_a_read_within_those_two_seconds { equal((Some(StatusCode::CREATED), 1)) }
                when the_read_comes_half_a_second_after_those_two_seconds {
                    let read = after(2, 500_000_000);
                    to gives_nothing { equal((None, 1)) }
                }
            }
            when the_html_file_has_only_its_change_time {
                let pair = Pair::HtmlWithOnly(Time::Changed);
                to answers_a_read_within_those_two_seconds { equal((Some(StatusCode::CREATED), 1)) }
                when the_read_comes_half_a_second_after_those_two_seconds {
                    let read = after(2, 500_000_000);
                    to gives_nothing { equal((None, 1)) }
                }
            }
            when the_latest_time_is_the_change_of_the_metadata_record {
                let pair = Pair::Timed(Latest::MetadataChanged);
                to answers_a_read_within_those_two_seconds { equal((Some(StatusCode::CREATED), 1)) }
                when the_read_comes_an_hour_later {
                    let read = after(3600, 0);
                    to gives_nothing { equal((None, 1)) }
                }
            }
            when the_latest_time_is_the_modification_of_the_metadata_record {
                let pair = Pair::Timed(Latest::MetadataModified);
                to answers_a_read_within_those_two_seconds { equal((Some(StatusCode::CREATED), 1)) }
                when the_read_comes_an_hour_later {
                    let read = after(3600, 0);
                    to gives_nothing { equal((None, 1)) }
                }
            }
        }
        when the_pair_was_recorded_just_before_two_seconds_after_its_latest_time {
            let records = vec![Record::Pair(after(1, 999_999_999))];
            let read = after(3600, 0);
            to gives_nothing_to_a_read_an_hour_later { equal((None, 1)) }
        }
        when the_pair_was_recorded_before_its_latest_time {
            let records = vec![Record::Pair(before(3600))];
            to answers_a_read_within_two_seconds_after_that_time { equal((Some(StatusCode::CREATED), 1)) }
            when the_read_comes_an_hour_later {
                let read = after(3600, 0);
                to gives_nothing { equal((None, 1)) }
            }
        }
        when the_pair_was_recorded_two_seconds_after_its_latest_time {
            let records = vec![Record::Pair(after(2, 0))];
            let read = after(3600, 0);
            to answers_a_read_an_hour_later { equal((Some(StatusCode::CREATED), 1)) }
            when the_read_comes_before_the_latest_time {
                let read = before(3600);
                to answers_it { equal((Some(StatusCode::CREATED), 1)) }
            }
            when the_files_have_no_device_and_inode {
                let pair = Pair::WithoutObjects;
                to answers_it { equal((Some(StatusCode::CREATED), 1)) }
                when the_length_of_the_html_file_differs {
                    let found = Some((File::Html, Part::Length));
                    to gives_nothing { equal((None, 1)) }
                }
            }
            when the_device_and_inode_of_the_html_file_differ {
                let found = Some((File::Html, Part::Object));
                to gives_nothing { equal((None, 1)) }
            }
            when the_length_of_the_html_file_differs {
                let found = Some((File::Html, Part::Length));
                to gives_nothing { equal((None, 1)) }
            }
            when the_modification_time_of_the_html_file_differs {
                let found = Some((File::Html, Part::Modified));
                to gives_nothing { equal((None, 1)) }
            }
            when the_change_time_of_the_html_file_differs {
                let found = Some((File::Html, Part::Changed));
                to gives_nothing { equal((None, 1)) }
            }
            when the_device_and_inode_of_the_metadata_record_differ {
                let found = Some((File::Metadata, Part::Object));
                to gives_nothing { equal((None, 1)) }
            }
            when the_length_of_the_metadata_record_differs {
                let found = Some((File::Metadata, Part::Length));
                to gives_nothing { equal((None, 1)) }
            }
            when the_modification_time_of_the_metadata_record_differs {
                let found = Some((File::Metadata, Part::Modified));
                to gives_nothing { equal((None, 1)) }
            }
            when the_change_time_of_the_metadata_record_differs {
                let found = Some((File::Metadata, Part::Changed));
                to gives_nothing { equal((None, 1)) }
            }
        }
        when a_file_of_the_pair_has_no_time {
            let records = vec![Record::Pair(after(3600, 0))];
            let read = after(3601, 999_999_999);
            when the_html_file_has_none {
                let pair = Pair::Untimed(Untimed::Html);
                to answers_a_read_within_two_seconds_after_the_record { equal((Some(StatusCode::CREATED), 1)) }
                when the_read_comes_two_seconds_after_the_record {
                    let read = after(3602, 0);
                    to gives_nothing { equal((None, 1)) }
                }
            }
            when the_metadata_record_has_none {
                let pair = Pair::Untimed(Untimed::Metadata);
                to answers_a_read_within_two_seconds_after_the_record { equal((Some(StatusCode::CREATED), 1)) }
                when the_read_comes_two_seconds_after_the_record {
                    let read = after(3602, 0);
                    to gives_nothing { equal((None, 1)) }
                }
            }
            when neither_file_has_one {
                let pair = Pair::Untimed(Untimed::Both);
                to answers_a_read_within_two_seconds_after_the_record { equal((Some(StatusCode::CREATED), 1)) }
                when the_read_comes_two_seconds_after_the_record {
                    let read = after(3602, 0);
                    to gives_nothing { equal((None, 1)) }
                }
            }
        }
        when the_memory_holds_other_pairs {
            let read = after(3600, 0);
            when it_holds_4095_of_them {
                let records = vec![Record::Others(4095), Record::Pair(after(2, 0))];
                to records_the_pair_beside_them { equal((Some(StatusCode::CREATED), 4096)) }
            }
            when it_holds_4096_of_them {
                let records = vec![Record::Others(4096), Record::Pair(after(2, 0))];
                to records_the_pair_in_place_of_one_of_them { equal((Some(StatusCode::CREATED), 4096)) }
            }
            when it_holds_the_pair_and_4095_of_them {
                let records = vec![
                    Record::Pair(after(2, 0)),
                    Record::Others(4095),
                    Record::Pair(after(3, 0)),
                ];
                to records_the_pair_again_in_its_place { equal((Some(StatusCode::CREATED), 4096)) }
            }
        }
    }
}
