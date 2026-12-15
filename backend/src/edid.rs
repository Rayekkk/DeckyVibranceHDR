// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms under GPL section 7: see ADDITIONAL-TERMS.md
// Copyright (c) 2026 Rayek

//! What the built-in panel's EDID says, as pure functions over its bytes.

use crate::lut::D65;

const CTA_EXTENSION_TAG: u8 = 0x02;
const DISPLAYID_EXTENSION_TAG: u8 = 0x70;
const DISPLAYID_CTA_DATA_BLOCK: u8 = 0x81;
const CTA_EXTENDED_TAG: u8 = 0x07;
const CTA_HDR_STATIC_METADATA: u8 = 0x06;
const EOTF_PQ_BIT: u8 = 1 << 2;
const REC709_RED: (f64, f64) = (0.640, 0.330);

/// A complete EDID: header, declared extension count and every checksum.
pub fn valid(blob: Option<&[u8]>) -> bool {
    let Some(blob) = blob else { return false };
    if blob.len() < 128 || blob[..8] != [0, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0] {
        return false;
    }
    let size = 128 * (1 + blob[126] as usize);
    blob.len() == size
        && blob
            .chunks(128)
            .all(|b| b.iter().map(|&x| x as u32).sum::<u32>() % 256 == 0)
}

pub fn red_primary(blob: &[u8]) -> Option<(f64, f64)> {
    if !valid(Some(blob)) {
        return None;
    }
    let low = blob[0x19] as u32;
    let red_x = (((blob[0x1B] as u32) << 2) | (low >> 6)) as f64 / 1024.0;
    let red_y = (((blob[0x1C] as u32) << 2) | ((low >> 4) & 0x03)) as f64 / 1024.0;
    if red_x == 0.0 {
        return Some(REC709_RED);
    }
    Some((red_x, red_y))
}

pub fn white_point(blob: &[u8]) -> (f64, f64) {
    if !valid(Some(blob)) || (blob[0x1B] == 0 && blob[0x19] >> 6 == 0) {
        return D65;
    }
    let low = blob[0x1A] as u32;
    let x = (((blob[0x21] as u32) << 2) | ((low >> 2) & 3)) as f64 / 1024.0;
    let y = (((blob[0x22] as u32) << 2) | (low & 3)) as f64 / 1024.0;
    if x <= 0.0 || y <= 0.0 || x + y >= 1.0 {
        return D65;
    }
    (x, y)
}

/// Err: a truncated block (Python's ValueError).
fn cta_collection_pq(block: &[u8], start: usize, end: usize) -> Result<bool, ()> {
    let mut pos = start;
    while pos < end {
        let length = (block[pos] & 0x1F) as usize;
        if length == 0 {
            break;
        }
        if pos + 1 + length > end {
            return Err(());
        }
        if block[pos] >> 5 == CTA_EXTENDED_TAG
            && length >= 3
            && block[pos + 1] == CTA_HDR_STATIC_METADATA
            && block[pos + 2] & EOTF_PQ_BIT != 0
        {
            return Ok(true);
        }
        pos += 1 + length;
    }
    Ok(false)
}

fn displayid_pq(block: &[u8]) -> Result<bool, ()> {
    let payload_length = block[2] as usize;
    let (mut pos, end) = (5, 5 + payload_length);
    if end > 127 {
        return Err(());
    }
    while pos + 2 < end {
        let (tag, body_length) = (block[pos], block[pos + 2] as usize);
        if tag == 0 && body_length == 0 {
            break;
        }
        let body = pos + 3;
        if body + body_length > end {
            return Err(());
        }
        if tag == DISPLAYID_CTA_DATA_BLOCK
            && cta_collection_pq(block, body, (body + body_length).min(end))?
        {
            return Ok(true);
        }
        pos = body + body_length;
    }
    Ok(false)
}

/// True if the display advertises SMPTE ST 2084 anywhere in its EDID; None when the EDID cannot be trusted.
pub fn supports_pq(blob: &[u8]) -> Option<bool> {
    if !valid(Some(blob)) {
        return None;
    }
    for index in 1..=blob[126] as usize {
        let block = &blob[128 * index..128 * (index + 1)];
        let found = if block[0] == CTA_EXTENSION_TAG {
            if block[1] < 3 {
                continue;
            }
            let end = if block[2] != 0 {
                block[2] as usize
            } else {
                127
            };
            if !(4..=127).contains(&end) {
                return None;
            }
            cta_collection_pq(block, 4, end)
        } else if block[0] == DISPLAYID_EXTENSION_TAG {
            displayid_pq(block)
        } else {
            Ok(false)
        };
        match found {
            Err(()) => return None,
            Ok(true) => return Some(true),
            Ok(false) => {}
        }
    }
    Some(false)
}
