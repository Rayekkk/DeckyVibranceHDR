// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms under GPL section 7: see ADDITIONAL-TERMS.md
// Copyright (c) 2026 Rayek

//! Generated inputs for the parsers of what others write: the panel's EDID and xprop's output. settings.json has its
//! own in control/settings_tests.rs.

use proptest::collection::vec;
use proptest::prelude::*;
use proptest::sample::{Index, select};

use crate::lut::D65;
use crate::tests::Scratch;
use crate::{edid, panel, x11};

fn config() -> ProptestConfig {
    ProptestConfig {
        failure_persistence: None, // no regression files in the repository
        ..ProptestConfig::default()
    }
}

// ---- EDID ----

const PQ: u8 = 1 << 2;

/// A CTA data block: its header byte (kind and length), then its content.
fn data_block(kind: u8, content: &[u8]) -> Vec<u8> {
    let mut block = vec![kind << 5 | content.len() as u8];
    block.extend(content);
    block
}

fn hdr_block(eotfs: u8) -> Vec<u8> {
    data_block(7, &[6, eotfs, 1])
}

/// A data block and whether it says PQ. The others hold bytes that would say so if they were read as blocks.
fn cta_data() -> impl Strategy<Value = (Vec<u8>, bool)> {
    let decoy = hdr_block(PQ);
    prop_oneof![
        2 => any::<u8>().prop_map(|eotfs| (hdr_block(eotfs), eotfs & PQ != 0)),
        // too short to hold what the block promises
        1 => any::<u8>().prop_map(|eotfs| (data_block(7, &[6, eotfs]), false)),
        2 => (0..7u8, vec(any::<u8>(), 0..5)).prop_map(move |(kind, mut content)| {
            content.extend(&decoy);
            (data_block(kind, &content), false)
        }),
        2 => (any::<u8>().prop_filter("not HDR", |t| *t != 6), vec(any::<u8>(), 0..8)).prop_map(
            |(tag, rest)| (data_block(7, &[&[tag, PQ, PQ][..], &rest].concat()), false)
        ),
    ]
}

fn cta_list() -> impl Strategy<Value = (Vec<u8>, bool)> {
    vec(cta_data(), 0..4).prop_map(|blocks| {
        let pq = blocks.iter().any(|b| b.1);
        (blocks.into_iter().flat_map(|b| b.0).collect(), pq)
    })
}

/// A CTA extension; what follows its data blocks (timings) is a block that says PQ, which must not count.
fn cta_extension(revision: u8, data: &[u8]) -> Vec<u8> {
    let end = 4 + data.len() as u8;
    [&[2, revision, end, 0][..], data, &hdr_block(PQ)].concat()
}

fn displayid_extension(payload: &[u8]) -> Vec<u8> {
    let header = [0x70, 0x13, payload.len() as u8, 0, 0];
    [&header[..], payload, &[0x81, 0, 4], &hdr_block(PQ)].concat()
}

/// An extension block (without its padding and checksum) and whether it says PQ.
fn extension() -> impl Strategy<Value = (Vec<u8>, bool)> {
    let displayid_block = prop_oneof![
        cta_list().prop_map(|(data, pq)| (0x81, data, pq)),
        (1..0x81u8).prop_map(|tag| (tag, hdr_block(PQ), false)),
    ];
    prop_oneof![
        3 => (3..=255u8, cta_list()).prop_map(|(rev, (data, pq))| (cta_extension(rev, &data), pq)),
        // no timings: the data blocks run to the padding
        1 => cta_list().prop_map(|(data, pq)| ([&[2, 3, 0, 0][..], &data].concat(), pq)),
        // before revision 3 there are no data blocks
        1 => (0..3u8).prop_map(|rev| (cta_extension(rev, &hdr_block(PQ)), false)),
        3 => (vec(displayid_block, 0..3), any::<bool>()).prop_map(|(blocks, padded)| {
            let pq = blocks.iter().any(|b| b.2);
            let mut payload: Vec<u8> = blocks
                .iter()
                .flat_map(|(tag, data, _)| [&[*tag, 0, data.len() as u8][..], data].concat())
                .collect();
            if padded {
                payload.extend([0; 4]);
            }
            (displayid_extension(&payload), pq)
        }),
        1 => any::<u8>()
            .prop_filter("a tag not read", |t| ![2, 0x70].contains(t))
            .prop_map(|tag| ([&[tag, 3, 8, 0][..], &hdr_block(PQ)].concat(), false)),
    ]
}

/// 128 bytes with a right checksum.
fn sealed(mut block: Vec<u8>) -> Vec<u8> {
    assert!(block.len() < 128, "{} bytes in a block", block.len());
    block.resize(127, 0);
    let sum = block.iter().fold(0u8, |sum, b| sum.wrapping_add(*b));
    block.push(sum.wrapping_neg());
    block
}

/// A whole EDID: `base` is bytes 8..126 of its first block.
fn whole(mut base: Vec<u8>, extensions: &[Vec<u8>]) -> Vec<u8> {
    base.resize(118, 0);
    let header = [0, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0];
    let first = [&header[..], &base, &[extensions.len() as u8]].concat();
    let blocks = std::iter::once(first).chain(extensions.iter().cloned());
    blocks.flat_map(sealed).collect()
}

/// Red x, y and white x, y as the EDID holds them (1024ths), in a base block full of `rest`.
fn with_colours([red_x, red_y, white_x, white_y]: [u16; 4], rest: u8) -> Vec<u8> {
    let mut base = vec![rest; 118];
    let mut put = |at: usize, byte: u16| base[at - 8] = byte as u8;
    let green = u16::from(rest & 0x0f);
    put(0x19, (red_x & 3) << 6 | (red_y & 3) << 4 | green);
    put(0x1A, green << 4 | (white_x & 3) << 2 | (white_y & 3));
    put(0x1B, red_x >> 2);
    put(0x1C, red_y >> 2);
    put(0x21, white_x >> 2);
    put(0x22, white_y >> 2);
    base
}

fn colours() -> impl Strategy<Value = [u16; 4]> {
    let one =
        || prop_oneof![2 => 0..1024u16, 2 => 300..700u16, 1 => select(vec![0, 1, 3, 4, 1023])];
    prop_oneof![
        4 => [one(), one(), one(), one()],
        // a white point on the edge of what exists: x + y = 1
        1 => (one(), one(), 1..1024u16).prop_map(|(red_x, red_y, x)| [red_x, red_y, x, 1024 - x]),
    ]
}

fn refused(blob: &[u8]) -> bool {
    !edid::valid(Some(blob))
        && edid::red_primary(blob).is_none()
        && edid::white_point(blob) == D65
        && edid::supports_pq(blob).is_none()
}

proptest! {
    #![proptest_config(config())]

    #[test]
    fn a_whole_edid_gives_the_colours_and_pq_it_holds(
        colours in colours(),
        rest in any::<u8>(),
        extensions in vec(extension(), 0..4),
    ) {
        let pq = extensions.iter().any(|e| e.1);
        let blocks: Vec<_> = extensions.into_iter().map(|e| e.0).collect();
        let blob = whole(with_colours(colours, rest), &blocks);
        prop_assert!(edid::valid(Some(&blob)));
        prop_assert_eq!(edid::supports_pq(&blob), Some(pq));
        let [red_x, red_y, white_x, white_y] = colours;
        let share = |n: u16| f64::from(n) / 1024.0;
        // no red: the panel gave no colours at all, so gamescope's defaults
        let red = if red_x == 0 { (0.640, 0.330) } else { (share(red_x), share(red_y)) };
        prop_assert_eq!(edid::red_primary(&blob), Some(red));
        let real = red_x != 0 && white_x != 0 && white_y != 0 && white_x + white_y < 1024;
        let white = if real { (share(white_x), share(white_y)) } else { D65 };
        prop_assert_eq!(edid::white_point(&blob), white);
    }

    #[test]
    fn a_cut_longer_or_changed_edid_is_not_trusted(
        colours in colours(),
        extensions in vec(extension(), 0..4),
        at in any::<Index>(),
        change in 1..=255u8,
        more in vec(any::<u8>(), 1..200),
    ) {
        let blocks: Vec<_> = extensions.into_iter().map(|e| e.0).collect();
        let blob = whole(with_colours(colours, 0), &blocks);
        let at = at.index(blob.len());
        prop_assert!(refused(&blob[..at]), "cut to {at} bytes");
        prop_assert!(refused(&[&blob[..], &more].concat()), "{} bytes more", more.len());
        let mut changed = blob;
        changed[at] = changed[at].wrapping_add(change);
        prop_assert!(refused(&changed), "byte {at} changed");
    }

    /// A data block that runs past its list: PQ found before it counts, nothing after it does.
    #[test]
    fn a_data_block_past_the_end_of_its_list_means_not_known(
        before in extension(),
        (good, pq) in cta_list(),
        after in extension(),
        over in 1..20u8,
        displayid in any::<bool>(),
        kind in 0..8u8,
    ) {
        // the last byte of the list is a header that promises `over` bytes more
        let data = [&good[..], &[kind << 5 | over]].concat();
        let bad = if displayid {
            displayid_extension(&[&[0x81, 0, data.len() as u8][..], &data].concat())
        } else {
            cta_extension(3, &data)
        };
        let blob = whole(vec![], &[before.0, bad, after.0]);
        prop_assert_eq!(edid::supports_pq(&blob), (before.1 || pq).then_some(true));
    }

    #[test]
    fn a_length_outside_its_block_means_not_known(
        cta_end in prop_oneof![1..4u8, 128..=255u8],
        displayid_length in 123..=255u8,
        block_length in 5..=255u8,
    ) {
        let said = |extension: Vec<u8>| edid::supports_pq(&whole(vec![], &[extension]));
        prop_assert_eq!(said([&[2, 3, cta_end, 0][..], &hdr_block(PQ)].concat()), None);
        let block = [&[0x81, 0, 4][..], &hdr_block(PQ)].concat();
        prop_assert_eq!(said(displayid_extension(&block)), Some(true));
        prop_assert_eq!(said([&[0x70, 0x13, displayid_length, 0, 0][..], &block].concat()), None);
        let long = [&[0x81, 0, block_length][..], &hdr_block(PQ)].concat();
        prop_assert_eq!(said(displayid_extension(&long)), None);
    }

    /// The checksums are right, so every byte reaches the parsers; without them almost nothing would.
    #[test]
    fn any_bytes_are_read_or_refused(
        bytes in vec(any::<u8>(), 0..400),
        base in vec(any::<u8>(), 118),
        extensions in vec((select(vec![2u8, 0x70, 0]), vec(any::<u8>(), 126)), 0..4),
    ) {
        prop_assert!(refused(&bytes));
        let blocks: Vec<_> = extensions.iter().map(|(tag, b)| [&[*tag][..], b].concat()).collect();
        let blob = whole(base, &blocks);
        prop_assert!(edid::valid(Some(&blob)));
        let (red_x, red_y) = edid::red_primary(&blob).unwrap();
        prop_assert!(red_x > 0.0 && red_x < 1.0 && (0.0..1.0).contains(&red_y));
        let (x, y) = edid::white_point(&blob);
        prop_assert!(x > 0.0 && y > 0.0 && x + y < 1.0, "{x} {y}");
        let pq = edid::supports_pq(&blob);
        prop_assert!(extensions.iter().any(|e| e.0 != 0) || pq == Some(false), "{pq:?}");
    }
}

#[test]
fn the_largest_edid_is_read_whole_and_a_longer_file_is_not_trusted() {
    let dir = Scratch::new("edid-size");
    let path = dir.0.join("edid");
    let read = |content: &[u8]| {
        std::fs::write(&path, content).unwrap();
        panel::read_edid(&path.to_string_lossy()).unwrap()
    };
    let mut blob = whole(vec![], &vec![vec![]; 255]);
    assert!(read(&blob) == blob, "cut or changed");
    assert!(edid::valid(Some(&blob)));
    blob.push(0);
    assert!(refused(&read(&blob)));
}

// ---- xprop ----

fn line(kind: &str, value: &str) -> String {
    format!("GAMESCOPE_ATOM({kind}) = {value}\n")
}

/// The text as xprop prints it: escapes for quotes, backslashes, newlines and tabs, octal for other control bytes and,
/// outside a UTF-8 locale (`ascii`), for every byte above 0x7e.
fn printed(bytes: &[u8], ascii: bool) -> Vec<u8> {
    let mut out = vec![b'"'];
    for &b in bytes {
        match b {
            b'\\' | b'"' => out.extend([b'\\', b]),
            b'\n' => out.extend(b"\\n"),
            b'\t' => out.extend(b"\\t"),
            0..0x20 | 0x7f => out.extend(format!("\\{b:03o}").bytes()),
            0x80.. if ascii => out.extend(format!("\\{b:03o}").bytes()),
            _ => out.push(b),
        }
    }
    out.push(b'"');
    out
}

/// Any Unicode, with what the escapes are made of over-represented.
fn path() -> impl Strategy<Value = String> {
    let special = "\\\"\n\t\0 =07nt/\u{1b}\u{7f}\u{e9}\u{1F50A}";
    let one = prop_oneof![any::<char>(), select(special.chars().collect::<Vec<_>>())];
    vec(one, 0..12).prop_map(String::from_iter)
}

/// The path, or None for one no file can have.
fn usable(path: &str) -> Option<String> {
    (!path.is_empty() && !path.contains('\0')).then(|| path.to_owned())
}

proptest! {
    #![proptest_config(config())]

    #[test]
    fn a_number_is_read_as_xprop_prints_it(value in any::<u32>(), other in any::<u32>()) {
        prop_assert_eq!(x11::parse_int_atom(&line("CARDINAL", &value.to_string())), Some(value.into()));
        let signed = value as i32;
        prop_assert_eq!(x11::parse_int_atom(&line("INTEGER", &signed.to_string())), Some(signed.into()));
        prop_assert_eq!(x11::parse_int_atom(&line("CARDINAL", &format!("{value}, {other}"))), None);
    }

    #[test]
    fn a_float_comes_back_from_its_atom_signed_or_not(bits in any::<u32>()) {
        let value = f32::from_bits(bits);
        let expected = value.is_finite().then_some(f64::from(value));
        prop_assert_eq!(x11::cardinal_to_float(bits.into()), expected);
        prop_assert_eq!(x11::cardinal_to_float((bits as i32).into()), expected);
        if let Some(value) = expected {
            let atom = line("CARDINAL", &x11::float_to_cardinal(value).to_string());
            let back = x11::parse_int_atom(&atom).and_then(x11::cardinal_to_float);
            prop_assert_eq!(back.map(f64::to_bits), Some(value.to_bits()));
        }
    }

    #[test]
    fn a_path_comes_back_from_what_xprop_prints(path in path(), ascii in any::<bool>()) {
        let text = String::from_utf8(printed(path.as_bytes(), ascii)).unwrap();
        prop_assert_eq!(x11::parse_string_atom(&line("UTF8_STRING", &text)), usable(&path), "{}", text);
    }

    #[test]
    fn a_path_that_is_not_utf8_is_read_with_replacements(path in vec(any::<u8>(), 0..12)) {
        let text = String::from_utf8(printed(&path, true)).unwrap();
        let expected = usable(&String::from_utf8_lossy(&path));
        prop_assert_eq!(x11::parse_string_atom(&line("STRING", &text)), expected, "{}", text);
    }

    #[test]
    fn an_octal_number_past_a_byte_is_kept_as_written(
        before in "[a-z]{0,6}",
        number in 0o400..=0o777u32,
        after in "[a-z]{0,6}",
    ) {
        let path = format!("{before}\\{number:o}{after}");
        let atom = line("UTF8_STRING", &format!("\"{path}\""));
        prop_assert_eq!(x11::parse_string_atom(&atom), Some(path));
    }

    #[test]
    fn cut_or_foreign_output_gives_no_wrong_kind_of_value(
        value in any::<u32>(),
        path in path(),
        cut in any::<Index>(),
        bytes in vec(any::<u8>(), 0..40),
        digits in "[+-]?[0-9]{1,60}",
    ) {
        let number = line("CARDINAL", &value.to_string());
        let read = x11::parse_int_atom(&number[..cut.index(number.len())]);
        prop_assert!(read.is_none_or(|n| value.to_string().starts_with(&n.to_string())), "{read:?}");
        let mut text = line("UTF8_STRING", "").into_bytes();
        text.extend(printed(path.as_bytes(), false));
        text.truncate(cut.index(text.len()));
        for bytes in [&text[..], &bytes, &[b"A(X) = ", &bytes[..]].concat(), &[b"A(X) = \"", &bytes[..], b"\""].concat()] {
            let out = String::from_utf8_lossy(bytes);
            let read = x11::parse_string_atom(&out);
            prop_assert!(read.is_none_or(|p| usable(&p).is_some()), "{out}");
            if let Some(n) = x11::parse_int_atom(&out) {
                let _ = x11::cardinal_to_float(n);
            }
        }
        // more digits than any integer holds are no value
        prop_assert_eq!(x11::parse_int_atom(&line("CARDINAL", &digits)), digits.parse().ok());
        prop_assert_eq!(x11::parse_int_atom("GAMESCOPE_ATOM:  not found.\n"), None);
        prop_assert_eq!(x11::parse_string_atom("GAMESCOPE_ATOM:  not found.\n"), None);
    }
}
