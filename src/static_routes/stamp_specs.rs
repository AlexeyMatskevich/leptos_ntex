//! The stamp that `verified::Stamp::of` takes of a file from its status, by
//! the name that the status is read through: the file that was written,
//! another name of that file, or another file with the same bytes and the
//! same time of modification.

use super::*;
use crate::tests::support::root::TempRoot;
use lets_expect::*;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// The name that the status is read through.
#[derive(Clone, Copy)]
enum Name {
    /// The name that the file was written at.
    Written,
    /// A hard link to the written file.
    HardLink,
    /// Another file.
    OtherFile,
}

/// The time of modification that each file of the specification is given.
fn modified() -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(1_000_000_000)
}

/// Writes `sixteen-byte-bod` to `path` and gives the file [`modified`] as
/// its time of modification.
fn write(path: &Path) {
    fs::write(path, "sixteen-byte-bod").unwrap();
    fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_times(fs::FileTimes::new().set_modified(modified()))
        .unwrap();
}

/// What the stamp of a status shows.
#[derive(Debug, PartialEq)]
struct Stamped {
    /// The length of the stamp.
    length: u64,
    /// The time of modification of the stamp.
    modified: Option<SystemTime>,
    /// Whether its change time is later than [`modified`].
    changed_later: bool,
    /// Whether it has a device and inode, equal to those of the stamp of the
    /// written file.
    object_of_the_written_file: bool,
}

/// The stamp of the status read through `name`.
fn stamp_through(name: Name) -> Stamped {
    let temp = TempRoot::new("stamp");
    let written = temp.join("page.html");
    write(&written);
    let path = match name {
        Name::Written => written.clone(),
        Name::HardLink => {
            let link = temp.join("link.html");
            fs::hard_link(&written, &link).unwrap();
            link
        }
        Name::OtherFile => {
            let other = temp.join("other.html");
            write(&other);
            other
        }
    };
    let of_written = verified::Stamp::of(&fs::metadata(&written).unwrap());
    let stamp = verified::Stamp::of(&fs::metadata(&path).unwrap());
    Stamped {
        length: stamp.length,
        modified: stamp.modified,
        changed_later: stamp.changed.is_some_and(|changed| changed > modified()),
        object_of_the_written_file: stamp.object.is_some() && stamp.object == of_written.object,
    }
}

lets_expect! {
    expect(stamp_through(name)) as the_stamp_of_a_file {
        let name = Name::Written;
        to gives_its_length_its_modification_time_a_later_change_time_and_its_device_and_inode {
            equal(Stamped { length: 16, modified: Some(modified()), changed_later: true, object_of_the_written_file: true })
        }
        when it_is_read_through_another_name_of_the_file {
            let name = Name::HardLink;
            to gives_the_device_and_inode_of_the_file { equal(Stamped { length: 16, modified: Some(modified()), changed_later: true, object_of_the_written_file: true }) }
        }
        when it_is_read_from_another_file_with_the_same_bytes_and_modification_time {
            let name = Name::OtherFile;
            to gives_another_device_and_inode { equal(Stamped { length: 16, modified: Some(modified()), changed_later: true, object_of_the_written_file: false }) }
        }
    }
}
