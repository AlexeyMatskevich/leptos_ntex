use super::*;
use crate::tests::temp_site_root;
use lets_expect::lets_expect;

/// The staging name of the HTML of `page.html`: the SHA-256 digest of
/// `page.html` between `.leptos-` and `.tmp`.
const PAGE_STAGING_NAME: &str =
    ".leptos-f2df9ef3a841d0bedc8043a847f93d51c2130ff2ab46f9d4c3750ebea994d365.tmp";
/// The staging name of the metadata of `page.html`: the SHA-256 digest of
/// `.leptos-static-metadata/page.html` between `.leptos-` and `.tmp`.
const METADATA_STAGING_NAME: &str =
    ".leptos-e6a6c17930d925dad81e0f4ab83a672fee9be1e3421d58c7d0dcfaf54c32ad33.tmp";

fn occupied_temporary() -> (Result<(), io::ErrorKind>, String, bool) {
    let root = temp_site_root("occupied_temp_contract");
    let outside = root.join("outside.txt");
    fs::write(&outside, "UNRELATED").unwrap();
    let name = PathBuf::from(PAGE_STAGING_NAME);
    std::os::unix::fs::symlink(&outside, root.join(&name)).unwrap();
    let dir =
        cap_std::fs::Dir::open_ambient_dir(root.as_path(), cap_std::ambient_authority()).unwrap();
    let lock = ScratchLock::acquire(&dir, Path::new("page.html")).unwrap();
    let result = lock
        .stage(Part::Html, b"RENDER")
        .map(drop)
        .map_err(|error| error.kind());
    (
        result,
        fs::read_to_string(&outside).unwrap(),
        fs::symlink_metadata(root.join(name)).is_ok_and(|meta| meta.file_type().is_symlink()),
    )
}
lets_expect! {
    expect(occupied_temporary()) as the_preexisting_temporary_entry {
        to does_not_modify_or_remove_a_foreign_entry { equal((Err(io::ErrorKind::AlreadyExists), "UNRELATED".to_owned(), true)) }
    }
}

/// An entry under the staging name of a file of `page.html` before that
/// file is staged.
#[derive(Clone, Copy, Debug)]
enum Occupant {
    Nothing,
    Remnant,
    HardLinkOfAnotherFile,
    RemnantOfAnEarlierVersion,
    Directory,
    Fifo,
}
#[derive(Debug, PartialEq, Eq)]
enum Kind {
    File,
    Directory,
    Fifo,
}
#[derive(Debug)]
struct StagingOverOccupant {
    /// The bytes under the staging name while the staged file lives, or
    /// the error of staging.
    staged: Result<String, io::ErrorKind>,
    /// The bytes of the other file of the fixture: the other name of a
    /// hard-linked occupant, or the file that an earlier version staged.
    other_name: Option<String>,
    /// The entry under the staging name once staging has ended.
    left: Option<Kind>,
}
fn staging_over(part: Part, occupant: Occupant) -> StagingOverOccupant {
    let root = temp_site_root("staging_over_occupant");
    let staging_name = match part {
        Part::Html => PAGE_STAGING_NAME,
        Part::Metadata => METADATA_STAGING_NAME,
    };
    let staging = root.join(staging_name);
    let other = match occupant {
        // 0.8.0 appended its process identifier and a counter.
        Occupant::RemnantOfAnEarlierVersion => root.join(format!("{staging_name}.4242.0")),
        _ => root.join("other.txt"),
    };
    match occupant {
        Occupant::Nothing => {}
        Occupant::Remnant => fs::write(&staging, "STALE").unwrap(),
        Occupant::HardLinkOfAnotherFile => {
            fs::write(&other, "UNRELATED").unwrap();
            fs::hard_link(&other, &staging).unwrap();
        }
        Occupant::RemnantOfAnEarlierVersion => fs::write(&other, "STALE").unwrap(),
        Occupant::Directory => fs::create_dir(&staging).unwrap(),
        Occupant::Fifo => assert!(
            std::process::Command::new("mkfifo")
                .arg(&staging)
                .status()
                .unwrap()
                .success()
        ),
    }
    let dir =
        cap_std::fs::Dir::open_ambient_dir(root.as_path(), cap_std::ambient_authority()).unwrap();
    let lock = ScratchLock::acquire(&dir, Path::new("page.html")).unwrap();
    let staged = lock
        .stage(part, b"RENDER")
        .and_then(|staged| {
            let bytes = fs::read_to_string(&staging);
            drop(staged);
            bytes
        })
        .map_err(|error| error.kind());
    let left = fs::symlink_metadata(&staging).ok().map(|metadata| {
        use std::os::unix::fs::FileTypeExt;
        match metadata.file_type() {
            kind if kind.is_dir() => Kind::Directory,
            kind if kind.is_fifo() => Kind::Fifo,
            _ => Kind::File,
        }
    });
    StagingOverOccupant {
        staged,
        other_name: fs::read_to_string(&other).ok(),
        left,
    }
}
lets_expect! {
    expect(staging_over(part, occupant)) as the_staging_name_of_a_page {
        let part = Part::Html;
        let occupant = Occupant::Nothing;
        to holds_the_staged_bytes { have(staged) equal(Ok("RENDER".to_owned())) }
        to is_removed_with_the_staged_file { have(left) equal(None) }
        when a_remnant_of_an_earlier_holder_is_there {
            let occupant = Occupant::Remnant;
            to is_taken_over_by_the_staged_bytes { have(staged) equal(Ok("RENDER".to_owned())) }
            to is_removed_with_the_staged_file { have(left) equal(None) }
        }
        when the_remnant_is_a_hard_link_of_another_file {
            let occupant = Occupant::HardLinkOfAnotherFile;
            to is_taken_over_by_the_staged_bytes { have(staged) equal(Ok("RENDER".to_owned())) }
            to leaves_the_other_file_unchanged { have(other_name) equal(Some("UNRELATED".to_owned())) }
        }
        when a_file_that_0_8_0_staged_is_beside_it {
            let occupant = Occupant::RemnantOfAnEarlierVersion;
            to holds_the_staged_bytes { have(staged) equal(Ok("RENDER".to_owned())) }
            to leaves_the_file_of_0_8_0 { have(other_name) equal(Some("STALE".to_owned())) }
        }
        when a_directory_is_there {
            let occupant = Occupant::Directory;
            to refuses_to_stage { have(staged) equal(Err(io::ErrorKind::AlreadyExists)) }
            to keeps_the_directory { have(left) equal(Some(Kind::Directory)) }
        }
        when a_fifo_is_there {
            let occupant = Occupant::Fifo;
            to refuses_to_stage { have(staged) equal(Err(io::ErrorKind::AlreadyExists)) }
            to keeps_the_fifo { have(left) equal(Some(Kind::Fifo)) }
        }
        when the_staged_file_is_the_metadata {
            let part = Part::Metadata;
            to holds_the_staged_bytes { have(staged) equal(Ok("RENDER".to_owned())) }
            to is_removed_with_the_staged_file { have(left) equal(None) }
            when a_remnant_of_an_earlier_holder_is_there {
                let occupant = Occupant::Remnant;
                to is_taken_over_by_the_staged_bytes { have(staged) equal(Ok("RENDER".to_owned())) }
                to is_removed_with_the_staged_file { have(left) equal(None) }
            }
            when a_directory_is_there {
                let occupant = Occupant::Directory;
                to refuses_to_stage { have(staged) equal(Err(io::ErrorKind::AlreadyExists)) }
                to keeps_the_directory { have(left) equal(Some(Kind::Directory)) }
            }
        }
    }
}
