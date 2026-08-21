// Tests for the Happy TAP writer/reader.
//
// TAP is a bare 3-byte-per-record relative format with no header and no colour
// storage. Each record encodes a per-axis delta in 0.1mm units as a balanced sum
// of 1/3/9/27/81, so a single record can move at most +/-121 (12.1mm). Anything
// longer must be split before the writer sees it, or encode_record logs and then
// emits bytes that decode to the wrong position.
//
// 1. Geometry must survive a write. The records are decoded here with an
//    independent decoder (not libembroidery's own reader) so we check the bytes a
//    Happy machine actually sees, and confirm that the pre-split octostitch
//    performs (correctForMaxStitchLength(12.0, 12.0)) keeps every record in
//    range -- including the travel from machine home to the first stitch, which
//    the splitter only reaches because embPattern_addStitchAbs prepends an
//    implicit HOME jump.
//
// 2. Colour changes and the terminator must be flagged. Byte 3 masked with 0xC3
//    gives 0x03 normal / 0x83 jump-trim / 0xC3 stop; 0xF3 alone ends the file.
//
// 3. A malformed file must not take the process down. readTap used to
//    dereference pattern->lastStitch unconditionally after the read loop, so a
//    file shorter than one record segfaulted the caller.

use libembroidery_sys::*;
use std::ffi::CString;

/// Decode a TAP stitch stream to absolute positions in 0.1mm units, paired with
/// the raw third byte, the way an external reader would.
fn decode_tap(bytes: &[u8]) -> Vec<(i32, i32, u8)> {
    let mut out = Vec::new();
    let (mut x, mut y) = (0i32, 0i32);
    for r in bytes.chunks_exact(3) {
        let (b0, b1, b2) = (r[0], r[1], r[2]);
        let mut dx = 0i32;
        let mut dy = 0i32;
        // b0 carries the 1s and 9s, b1 the 3s and 27s, b2 only the 81s.
        for (byte, small, large) in [(b0, 1, 9), (b1, 3, 27)] {
            if byte & 0x01 != 0 {
                dx += small
            }
            if byte & 0x02 != 0 {
                dx -= small
            }
            if byte & 0x04 != 0 {
                dx += large
            }
            if byte & 0x08 != 0 {
                dx -= large
            }
            if byte & 0x80 != 0 {
                dy += small
            }
            if byte & 0x40 != 0 {
                dy -= small
            }
            if byte & 0x20 != 0 {
                dy += large
            }
            if byte & 0x10 != 0 {
                dy -= large
            }
        }
        if b2 & 0x04 != 0 {
            dx += 81
        }
        if b2 & 0x08 != 0 {
            dx -= 81
        }
        if b2 & 0x20 != 0 {
            dy += 81
        }
        if b2 & 0x10 != 0 {
            dy -= 81
        }
        x += dx;
        y += dy;
        out.push((x, y, b2));
        if b2 == 0xF3 {
            break;
        }
    }
    out
}

/// Write `pts` through the same pipeline octostitch's exporter uses: split every
/// move to <=12mm, snap to the 0.1mm grid the format encodes, then write.
unsafe fn write_tap(path: &str, threads: &[EmbColor], pts: &[(f64, f64, i32)]) {
    let p = embPattern_create();
    assert!(!p.is_null());
    let empty = CString::new("").unwrap();
    for c in threads {
        embPattern_addThread(
            p,
            EmbThread {
                color: *c,
                description: empty.as_ptr(),
                catalogNumber: empty.as_ptr(),
            },
        );
    }
    for (x, y, flags) in pts {
        embPattern_addStitchAbs(p, *x, *y, *flags, 1);
    }
    embPattern_correctForMaxStitchLength(p, 12.0, 12.0);
    let mut node = emb_pattern_stitch_list(p);
    while !node.is_null() {
        let s = &mut (*node).stitch;
        s.xx = (s.xx * 10.0).round() / 10.0;
        s.yy = (s.yy * 10.0).round() / 10.0;
        node = (*node).next;
    }
    let c_path = CString::new(path).unwrap();
    assert_eq!(embPattern_write(p, c_path.as_ptr()), 1, "writeTap failed");
    embPattern_free(p);
}

fn tmp(name: &str) -> String {
    std::env::temp_dir()
        .join(name)
        .to_string_lossy()
        .into_owned()
}

#[test]
fn tap_geometry_survives_a_write() {
    let path = tmp("libembroidery_tap_geometry.tap");
    // Deliberately awkward: a design far from home (so the opening travel needs
    // splitting), negative coordinates, and a 0.1mm-odd delta.
    let design = [
        (-40.0, 25.0, JUMP),
        (-35.0, 25.0, 0),
        (-35.0, 32.3, 0),
        (-49.2, 32.3, 0),    // 14.2mm: one record too long, must split
        (60.0, -30.0, JUMP), // ~109mm travel
        (65.0, -30.0, 0),
        (65.0, -30.0, END),
    ];
    unsafe { write_tap(&path, &[EmbColor { r: 255, g: 0, b: 0 }], &design) };

    let bytes = std::fs::read(&path).unwrap();
    assert_eq!(
        bytes.len() % 3,
        0,
        "TAP must be a whole number of 3-byte records"
    );
    let recs = decode_tap(&bytes);

    // Every design point must appear in the decoded stream, in order. Split
    // records add intermediate points, so walk forward rather than zip.
    let mut at = 0usize;
    for (x, y, _) in &design {
        let want = ((x * 10.0).round() as i32, (y * 10.0).round() as i32);
        let found = recs[at..]
            .iter()
            .position(|r| (r.0, r.1) == want)
            .unwrap_or_else(|| {
                panic!(
                    "design point ({},{}) missing from TAP after record {}",
                    x, y, at
                )
            });
        at += found;
    }

    // No record may exceed the +/-121 the encoding can represent, or the writer
    // silently emitted wrong bytes.
    let mut prev = (0i32, 0i32);
    for (i, (x, y, _)) in recs.iter().enumerate() {
        let (dx, dy) = (x - prev.0, y - prev.1);
        assert!(
            dx.abs() <= 121 && dy.abs() <= 121,
            "record {} delta ({},{}) is outside the encodable range",
            i, dx, dy
        );
        prev = (*x, *y);
    }

    let last = recs.last().unwrap();
    assert_eq!(
        (last.0, last.1),
        (650, -300),
        "design ends at the wrong point"
    );
}

#[test]
fn tap_flags_colour_change_and_end() {
    let path = tmp("libembroidery_tap_flags.tap");
    let design = [
        (0.0, 0.0, JUMP),
        (5.0, 0.0, 0),
        (5.0, 0.0, TRIM),
        (5.0, 0.0, STOP), // colour change
        (10.0, 0.0, 0),
        (10.0, 0.0, END),
    ];
    let red = EmbColor { r: 255, g: 0, b: 0 };
    let blue = EmbColor { r: 0, g: 0, b: 255 };
    unsafe { write_tap(&path, &[red, blue], &design) };

    let bytes = std::fs::read(&path).unwrap();
    let recs = decode_tap(&bytes);
    let kinds: Vec<u8> = recs
        .iter()
        .map(|r| if r.2 == 0xF3 { 0xF3 } else { r.2 & 0xC3 })
        .collect();

    assert!(
        kinds.contains(&0xC3),
        "no colour-change (0xC3) record was written"
    );
    assert!(kinds.contains(&0x83), "no jump/trim (0x83) record was written");
    assert_eq!(
        kinds.last(),
        Some(&0xF3),
        "file must end with the 0xF3 terminator"
    );
    // Nothing may follow the terminator.
    assert_eq!(recs.len() * 3, bytes.len());
}

#[test]
fn tap_reads_back_through_libembroidery() {
    let path = tmp("libembroidery_tap_readback.tap");
    let design = [(0.0, 0.0, JUMP), (12.5, 4.0, 0), (12.5, 4.0, END)];
    unsafe { write_tap(&path, &[EmbColor { r: 0, g: 0, b: 0 }], &design) };

    unsafe {
        let p = embPattern_create();
        let c = CString::new(path).unwrap();
        assert_eq!(embPattern_read(p, c.as_ptr()), 1, "readTap failed");
        let mut node = emb_pattern_stitch_list(p);
        let mut last = (0.0f64, 0.0f64);
        while !node.is_null() {
            let s = (*node).stitch;
            last = (s.xx, s.yy);
            node = (*node).next;
        }
        assert!(
            (last.0 - 12.5).abs() < 0.05 && (last.1 - 4.0).abs() < 0.05,
            "round-trip landed at {:?}, expected (12.5, 4.0)",
            last
        );
        embPattern_free(p);
    }
}

/// A file too short to hold one record left `pattern->lastStitch` null, and the
/// post-read END check dereferenced it. Import is user-facing, so a truncated or
/// empty file must fail cleanly instead of killing the process. The same
/// unguarded check existed in the DST, EXP and T01 readers.
#[test]
fn short_files_do_not_crash_the_readers() {
    for ext in ["tap", "t01", "dst", "exp"] {
        for (label, body) in [("empty", &[][..]), ("truncated", &[0x01, 0x00][..])] {
            let path = tmp(&format!("libembroidery_short_{label}.{ext}"));
            std::fs::write(&path, body).unwrap();
            unsafe {
                let p = embPattern_create();
                let c = CString::new(path.clone()).unwrap();
                // Return code is not asserted -- readers disagree on whether an
                // empty file is an error. Surviving the call is the point.
                let _ = embPattern_read(p, c.as_ptr());
                embPattern_free(p);
            }
        }
    }
}
