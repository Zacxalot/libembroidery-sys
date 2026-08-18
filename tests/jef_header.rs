// Regression tests for the JEF (Janome) header.
//
// JEF files written by this library used to load in third-party tools but were
// rejected by Janome software and machines, because everything around the
// stitch data was wrong:
//
//   * the hoop code came from a mis-ordered enum (110x110 listed as 1, when 1 is
//     the 50x50 free arm hoop) and was chosen by comparing 0.1mm values against
//     millimetre thresholds, so every design over ~14mm claimed to fit the
//     smallest hoop there is;
//   * the design height was computed from `embRect_width`, so the recorded
//     extents and three of the five hoop margins described a square design;
//   * the "stitch count" field is the length of the stitch block in 2-byte
//     words, but the writer stored the number of stitches plus a fudge for
//     colour padding it never emitted, leaving the count short;
//   * the colour section must be N palette entries followed by N 0x0D markers.
//     The writer padded the two lists to six entries between them, which only
//     came out correct at exactly three colours.
//
// The header is decoded here by hand rather than through `readJef`, which shares
// (and would therefore hide) the writer's assumptions.

use libembroidery_sys::*;
use std::convert::TryInto; // not in the 2018 prelude
use std::ffi::CString;

const HOOP_110X110: i32 = 0;
const HOOP_50X50: i32 = 1;
const HOOP_140X200: i32 = 2;
const HOOP_126X110: i32 = 3;

struct Header {
    stitch_offset: usize,
    format_flags: i32,
    colors: i32,
    point_count: i32,
    hoop: i32,
    extents: [i32; 4],
    edge_110: [i32; 4],
    edge_50: [i32; 4],
    edge_140: [i32; 4],
    edge_custom: [i32; 4],
    palette: Vec<i32>,
    markers: Vec<i32>,
}

fn i32_at(bytes: &[u8], offset: usize) -> i32 {
    i32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

fn rect_at(bytes: &[u8], offset: usize) -> [i32; 4] {
    [
        i32_at(bytes, offset),
        i32_at(bytes, offset + 4),
        i32_at(bytes, offset + 8),
        i32_at(bytes, offset + 12),
    ]
}

fn parse_header(bytes: &[u8]) -> Header {
    let colors = i32_at(bytes, 24);
    let n = colors.max(0) as usize;
    Header {
        stitch_offset: i32_at(bytes, 0) as usize,
        format_flags: i32_at(bytes, 4),
        colors,
        point_count: i32_at(bytes, 28),
        hoop: i32_at(bytes, 32),
        extents: rect_at(bytes, 36),
        edge_110: rect_at(bytes, 52),
        edge_50: rect_at(bytes, 68),
        edge_140: rect_at(bytes, 84),
        edge_custom: rect_at(bytes, 100),
        palette: (0..n).map(|k| i32_at(bytes, 0x74 + k * 4)).collect(),
        markers: (0..n).map(|k| i32_at(bytes, 0x74 + (n + k) * 4)).collect(),
    }
}

/// Decode the stitch block back to absolute positions in 0.1mm units, the way a
/// machine reads it. Also returns the block's length in 2-byte words.
fn decode_stitches(bytes: &[u8], offset: usize) -> (Vec<(i32, i32)>, usize) {
    let mut out = Vec::new();
    let (mut x, mut y) = (0i32, 0i32);
    let mut p = offset;
    while p + 1 < bytes.len() {
        let (mut b0, mut b1) = (bytes[p], bytes[p + 1]);
        p += 2;
        if b0 == 0x80 {
            if b1 == 0x10 {
                break;
            }
            assert!(
                matches!(b1, 1 | 2 | 4 | 6),
                "unknown 0x80 control byte {:#04x} at {}",
                b1,
                p
            );
            b0 = bytes[p];
            b1 = bytes[p + 1];
            p += 2;
        }
        x += b0 as i8 as i32;
        y += b1 as i8 as i32;
        out.push((x, y));
    }
    (out, (p - offset) / 2)
}

/// Writes a rectangular outline `width` x `height` mm, split across one colour
/// block per entry in `colors`, and returns the file's bytes.
fn write_design(path: &str, width: f64, height: f64, colors: &[EmbColor]) -> Vec<u8> {
    unsafe {
        let p = embPattern_create();
        assert!(!p.is_null());
        let empty = CString::new("").unwrap();

        let corners = [
            (0.0, 0.0),
            (width, 0.0),
            (width, height),
            (0.0, height),
            (0.0, 0.0),
        ];
        embPattern_addThread(
            p,
            EmbThread {
                color: colors[0],
                description: empty.as_ptr(),
                catalogNumber: empty.as_ptr(),
            },
        );
        embPattern_addStitchAbs(p, 0.0, 0.0, JUMP, 1);

        // Trace the bounding rectangle, changing colour at the end of a side so
        // every block carries real stitches.
        let mut next_color = 1;
        for (side, w) in corners.windows(2).enumerate() {
            let ((x0, y0), (x1, y1)) = (w[0], w[1]);
            for step in 1..=10 {
                let t = step as f64 / 10.0;
                embPattern_addStitchAbs(p, x0 + (x1 - x0) * t, y0 + (y1 - y0) * t, NORMAL, 1);
            }
            if next_color < colors.len() && side + 1 < corners.len() - 1 {
                embPattern_addStitchAbs(p, x1, y1, STOP, 1);
                embPattern_addThread(
                    p,
                    EmbThread {
                        color: colors[next_color],
                        description: empty.as_ptr(),
                        catalogNumber: empty.as_ptr(),
                    },
                );
                next_color += 1;
            }
        }
        assert_eq!(next_color, colors.len(), "test design lost a colour block");
        embPattern_addStitchAbs(p, 0.0, 0.0, END, 1);

        let c_path = CString::new(path).unwrap();
        let rc = embPattern_write(p, c_path.as_ptr());
        assert_eq!(rc, 1, "embPattern_write failed for {path}");
        embPattern_free(p);
    }
    std::fs::read(path).unwrap()
}

fn out_path(name: &str) -> String {
    std::env::temp_dir().join(name).to_string_lossy().into_owned()
}

const BLACK: EmbColor = EmbColor { r: 0, g: 0, b: 0 };
const RED: EmbColor = EmbColor { r: 255, g: 0, b: 0 };
const BLUE: EmbColor = EmbColor { r: 0, g: 0, b: 240 };

#[test]
fn header_describes_the_real_design() {
    let path = out_path("libembroidery_jef_header.jef");
    let bytes = write_design(&path, 98.0, 28.0, &[BLACK, RED, BLUE]);
    let h = parse_header(&bytes);

    assert_eq!(h.format_flags, 0x14, "format flag should be 0x14");
    assert_eq!(h.colors, 3);
    assert_eq!(
        h.stitch_offset,
        0x74 + 3 * 8,
        "stitch offset must cover N palette entries plus N markers"
    );

    // A 98 x 28mm design is not square, so the extents must record both axes.
    // Deriving the height from the width made all four values equal.
    assert_eq!(h.extents, [490, 140, 490, 140]);

    // ...and it fits the 126x110 hoop. Code 1 means the 50x50 free arm hoop,
    // which is what every design used to claim.
    assert_eq!(h.hoop, HOOP_126X110);

    // Margins: comfortably inside 110x110 and 140x200, too wide for 50x50.
    assert_eq!(h.edge_110, [550 - 490, 550 - 140, 550 - 490, 550 - 140]);
    assert_eq!(h.edge_50, [-1, -1, -1, -1]);
    assert_eq!(h.edge_140, [700 - 490, 1000 - 140, 700 - 490, 1000 - 140]);
    assert_eq!(h.edge_custom, h.edge_140);

    // Colour section: one palette entry per block, then one 0x0D each. Index 0
    // is a placeholder meaning "no thread" and must never be used.
    assert_eq!(h.palette.len(), 3);
    assert!(h.palette.iter().all(|&c| c >= 1), "palette: {:?}", h.palette);
    assert_eq!(h.markers, vec![0x0D; 3]);
}

#[test]
fn point_count_is_the_stitch_block_length_in_words() {
    let path = out_path("libembroidery_jef_count.jef");
    let bytes = write_design(&path, 98.0, 28.0, &[BLACK, RED, BLUE]);
    let h = parse_header(&bytes);
    let (stitches, words) = decode_stitches(&bytes, h.stitch_offset);

    assert_eq!(
        h.point_count as usize, words,
        "header count must equal the stitch block length in 2-byte words"
    );
    assert_eq!(
        h.stitch_offset + words * 2,
        bytes.len(),
        "stitch block must run to the end of the file"
    );
    assert_eq!(&bytes[bytes.len() - 2..], &[0x80, 0x10], "2-byte END marker");

    // The decoded geometry still has to match the design that went in.
    let (min_x, max_x) = stitches
        .iter()
        .fold((i32::MAX, i32::MIN), |(a, b), s| (a.min(s.0), b.max(s.0)));
    let (min_y, max_y) = stitches
        .iter()
        .fold((i32::MAX, i32::MIN), |(a, b), s| (a.min(s.1), b.max(s.1)));
    assert_eq!((max_x - min_x, max_y - min_y), (980, 280));
}

#[test]
fn hoop_code_scales_with_the_design() {
    for (w, h, expected) in [
        (30.0, 30.0, HOOP_50X50),
        (98.0, 28.0, HOOP_126X110),
        (130.0, 150.0, HOOP_140X200),
        (250.0, 250.0, HOOP_110X110), // nothing fits; falls back to standard
    ] {
        let path = out_path(&format!("libembroidery_jef_hoop_{w}x{h}.jef"));
        let bytes = write_design(&path, w, h, &[BLACK]);
        assert_eq!(
            parse_header(&bytes).hoop,
            expected,
            "hoop code for a {w} x {h}mm design"
        );
    }
}

#[test]
fn colour_section_pairs_up_at_any_count() {
    // The old writer padded palette + markers to six entries between them, so
    // only a three-colour design came out with matching list lengths.
    for colors in [
        vec![BLACK],
        vec![BLACK, RED],
        vec![BLACK, RED, BLUE],
        vec![BLACK, RED, BLUE, RED],
    ] {
        let n = colors.len();
        let path = out_path(&format!("libembroidery_jef_colors_{n}.jef"));
        let bytes = write_design(&path, 60.0, 40.0, &colors);
        let h = parse_header(&bytes);

        assert_eq!(h.colors as usize, n);
        assert_eq!(h.stitch_offset, 0x74 + n * 8, "{n} colours");
        assert_eq!(h.palette.len(), n);
        assert_eq!(h.markers, vec![0x0D; n], "{n} colours");

        // Adjacent blocks of different threads must not share a palette entry,
        // or they read back as a single colour.
        for pair in h.palette.windows(2) {
            assert_ne!(pair[0], pair[1], "{n} colours: {:?}", h.palette);
        }

        let (_, words) = decode_stitches(&bytes, h.stitch_offset);
        assert_eq!(h.point_count as usize, words, "{n} colours");
    }
}
