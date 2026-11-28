// ----- the unwind tables of this test binary on macOS ----------------------
// The compact unwind table of a Mach-O image (`__TEXT,__unwind_info`) stores
// the offset of a function's DWARF FDE in 24 bits. When `__TEXT,__eh_frame`
// grows past 16 MiB, the FDEs past that offset no longer fit, and libunwind
// finds them by a linear scan of the whole section on every frame of every
// unwind. A panic that crosses such frames then takes about a second instead
// of a few milliseconds, and the specs whose application code panics run out
// of their waits under a parallel run. On aarch64-apple-darwin the rustflags
// in .cargo/config.toml keep the section small; this spec fails when the
// section comes within `EH_FRAME_MARGIN` of the limit and when it reaches it.

use lets_expect::lets_expect;

/// The largest `__eh_frame` whose every FDE offset fits the 24 bits of the
/// compact unwind table.
const EH_FRAME_LIMIT: u64 = 1 << 24;

/// The room that the section keeps below `EH_FRAME_LIMIT`, so that this spec
/// fails while the specs that unwind are still fast.
const EH_FRAME_MARGIN: u64 = 2 << 20;

/// The size of the section `__TEXT,__eh_frame` of the executable of this
/// process, read from the load commands of its 64-bit Mach-O header; `None`
/// when the executable has no such section.
fn eh_frame_size() -> Option<u64> {
    use std::io::Read;

    const MH_MAGIC_64: u32 = 0xfeed_facf;
    const LC_SEGMENT_64: u32 = 0x19;
    const HEADER: usize = 32;
    const SEGMENT: usize = 72;
    const SECTION: usize = 80;

    #[allow(
        clippy::disallowed_methods,
        reason = "the spec reads the file of the test binary; it does not start it"
    )]
    let binary = std::env::current_exe().ok()?;
    let mut file = std::fs::File::open(binary).ok()?;
    let mut header = [0u8; HEADER];
    file.read_exact(&mut header).ok()?;
    let word = |bytes: &[u8], at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
    assert_eq!(
        word(&header, 0),
        MH_MAGIC_64,
        "the test binary is a 64-bit Mach-O image"
    );
    let commands = word(&header, 16) as usize;
    let mut table = vec![0u8; word(&header, 20) as usize];
    file.read_exact(&mut table).ok()?;

    let name = |bytes: &[u8]| {
        bytes
            .split(|byte| *byte == 0)
            .next()
            .unwrap_or_default()
            .to_vec()
    };
    let mut at = 0;
    for _ in 0..commands {
        let (cmd, size) = (word(&table, at), word(&table, at + 4) as usize);
        if cmd == LC_SEGMENT_64 && name(&table[at + 8..at + 24]) == b"__TEXT" {
            let sections = word(&table, at + 64) as usize;
            for index in 0..sections {
                let section = &table[at + SEGMENT + index * SECTION..][..SECTION];
                if name(&section[..16]) == b"__eh_frame" {
                    return Some(u64::from_le_bytes(section[40..48].try_into().unwrap()));
                }
            }
        }
        at += size;
    }
    None
}

lets_expect! {
    expect(eh_frame_size()) as the_eh_frame_of_this_test_binary {
        to is_found {
            match_pattern!(Some(_)),
        }
    }
    expect(eh_frame_size().filter(|size| *size >= EH_FRAME_LIMIT)) as an_eh_frame_of_at_least_16_mib {
        to is_absent_from_this_test_binary {
            equal(None),
        }
    }
    expect(eh_frame_size().filter(|size| *size > EH_FRAME_LIMIT - EH_FRAME_MARGIN)) as an_eh_frame_within_2_mib_of_16_mib {
        to is_absent_from_this_test_binary {
            equal(None),
        }
    }
}
