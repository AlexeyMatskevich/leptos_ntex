//! The reads of a stored static page and the digest checks that they make,
//! by who wrote the pair of the page and what changed it between two reads.

use super::*;
use crate::tests::{run_ntex, temp_site_root};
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
    Republish,
}
/// The digest checks of the first read, those of the second read, and the
/// status that the second read gives or the kind of its error; the error of
/// the first publication when it failed.
type Observation = Result<(u64, u64, Result<Option<StatusCode>, io::ErrorKind>), String>;
async fn publish_page(
    root: &Path,
    policy: Option<StaticRoutePolicy>,
    status: StatusCode,
    html: &str,
) -> Result<(), String> {
    let options = LeptosOptions::builder()
        .output_name("verified_snapshot")
        .site_root(root.to_string_lossy().into_owned())
        .build();
    let response = ResponseOptions::default();
    response.set_status(status);
    write_static_route_managed(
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
async fn repeated_reads(writer: Writer, change: Change) -> Observation {
    let temp = temp_site_root("verified_snapshot");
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
    read_paired_static_file(&root, &path).unwrap();
    let first = digests.passes();
    match change {
        Change::None => {}
        Change::RewriteInPlace => fs::write(&path, "SAME-LENGTH-BODY").unwrap(),
        Change::Republish => {
            publish_page(&root, policy, StatusCode::ACCEPTED, "another-body")
                .await
                .unwrap();
        }
    }
    let second = read_paired_static_file(&root, &path)
        .map(|(_, parts)| parts.and_then(|parts| parts.status))
        .map_err(|error| error.kind());
    Ok((first, digests.passes() - first, second))
}
lets_expect! {
    expect(run_ntex(repeated_reads(writer, change))) as the_repeated_static_read {
        let writer = Writer::ThisProcess;
        let change = Change::None;
        when the_publisher_of_this_process_wrote_the_pair_at_the_read_path {
            to reads_it_without_hashing_the_body { equal(Ok((0, 0, Ok(Some(StatusCode::CREATED))))) }
            when the_html_bytes_change_in_place {
                let change = Change::RewriteInPlace;
                to verifies_again_and_rejects_the_torn_pair { equal(Ok((0, 1, Err(io::ErrorKind::InvalidData)))) }
            }
            when the_pair_is_republished {
                let change = Change::Republish;
                to reads_the_new_pair_without_hashing_its_body { equal(Ok((0, 0, Ok(Some(StatusCode::ACCEPTED))))) }
            }
        }
        when the_publisher_of_this_process_wrote_the_pair_under_a_policy {
            let writer = Writer::ThisProcessUnderPolicy;
            to reads_it_without_hashing_the_body { equal(Ok((0, 0, Ok(Some(StatusCode::CREATED))))) }
            when the_html_bytes_change_in_place {
                let change = Change::RewriteInPlace;
                to verifies_again_and_rejects_the_torn_pair { equal(Ok((0, 1, Err(io::ErrorKind::InvalidData)))) }
            }
            when the_pair_is_republished {
                let change = Change::Republish;
                to reads_the_new_pair_without_hashing_its_body { equal(Ok((0, 0, Ok(Some(StatusCode::ACCEPTED))))) }
            }
        }
        // A first publication that could not record the pair leaves no entry
        // at the read path, as the renamed root does, and the failure armed
        // for it is taken by that one publication; the changes between the
        // reads are varied under the renamed root.
        when the_publisher_of_this_process_could_not_record_the_pair {
            let writer = Writer::ThisProcessFailingToRecord;
            to publishes_it_and_verifies_it_once_on_the_first_read { equal(Ok((1, 0, Ok(Some(StatusCode::CREATED))))) }
        }
        when the_site_root_was_renamed_after_publication {
            let writer = Writer::MovedRoot;
            to verifies_the_pair_once_and_reuses_it { equal(Ok((1, 0, Ok(Some(StatusCode::CREATED))))) }
            when the_html_bytes_change_in_place {
                let change = Change::RewriteInPlace;
                to verifies_again_and_rejects_the_torn_pair { equal(Ok((1, 1, Err(io::ErrorKind::InvalidData)))) }
            }
            when the_pair_is_republished {
                let change = Change::Republish;
                to reads_the_new_pair_without_hashing_its_body { equal(Ok((1, 0, Ok(Some(StatusCode::ACCEPTED))))) }
            }
        }
    }
}
