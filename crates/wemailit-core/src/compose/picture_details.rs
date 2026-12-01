//! Removing location and camera details from a picture put in the text of a
//! message, **without decoding or re-encoding it**: the picture's own image
//! data is copied byte for byte, and only the metadata blocks around it are
//! left out. Nothing here loses quality.
//!
//! Per format (decided by the bytes, never by a name or a declared type):
//!
//! - **JPEG**: the segments before the image data are walked. Left out: every
//!   `APP1` (Exif, which holds GPS position, camera, lens, serial numbers,
//!   dates and a thumbnail; XMP, which can hold the same), `APP2` other than an
//!   ICC colour profile (`MPF` and `FPXR`, which point at more pictures with
//!   their own Exif), `APP3` to `APP13` (`APP13` is Photoshop/IPTC: captions,
//!   places, names), `APP15`, comments (`COM`), a `JFXX` `APP0`, and anything
//!   after the end-of-image marker (the extra pictures `MPF` points at, and
//!   phone makers' trailers). Kept: the `JFIF` `APP0`, the ICC profile
//!   (`APP2 ICC_PROFILE`), the `Adobe` `APP14` (needed to decode the colours
//!   right) and every coding segment. The Exif **orientation** is the only
//!   value carried over, in a new minimal Exif block holding that one tag, so
//!   a phone photo is not shown on its side.
//! - **PNG**: chunks are kept from an allow-list (`IHDR`, `PLTE`, `IDAT`,
//!   `IEND`, transparency, colour and gamma chunks, `bKGD`, `hIST`, `pHYs`,
//!   `sPLT` and the animation chunks). Left out: `eXIf`, `tEXt`, `zTXt`,
//!   `iTXt` (text, XMP), `tIME`, any other ancillary chunk, and anything after
//!   `IEND`. A critical chunk not on the list refuses the picture.
//! - **WebP**: `EXIF` and `XMP ` chunks (and any chunk not known) are left
//!   out, their flags in `VP8X` cleared and the RIFF size written again. Kept:
//!   `VP8 `, `VP8L`, `VP8X`, `ALPH`, `ANIM`, `ANMF`, `ICCP`.
//! - **GIF**: comment extensions and application extensions other than the
//!   looping ones (`NETSCAPE2.0`, `ANIMEXTS1.0`) and an ICC profile are left
//!   out (XMP lives in an application extension). Every frame and its
//!   graphic control extension is kept.
//!
//! The `JFIF` `APP0` keeps only its fixed fields: a thumbnail inside it (which
//! can show the picture as it was before it was cropped) is left out and its
//! size written as 0 × 0. The GIF plain-text extension (free text inside the
//! file, which browsers do not draw) is left out too.
//!
//! When the person chose to keep the details ([`keep_details`]), the same walk
//! is made: every metadata block is kept, but a picture that cannot be walked
//! is still refused, and anything after the end of the image (the extra
//! pictures `MPF` points at, appended data) is still left out.
//!
//! Anything that cannot be walked to the end (a truncated or malformed
//! picture, more than [`MAX_STEPS`] blocks) answers `None`: the picture is
//! then refused, never sent with its details.

/// Most segments, chunks or blocks walked in one picture.
pub(crate) const MAX_STEPS: u32 = 300_000;

/// The picture with its location and camera details removed (see the module
/// docs), or `None` when it is not a PNG, JPEG, GIF or WebP that can be
/// walked to the end.
pub(crate) fn remove_details(data: &[u8]) -> Option<Vec<u8>> {
    walk(data, false)
}

/// The picture with its details kept but checked: walked to the end, with
/// nothing after the end of the image. `None` as for [`remove_details`].
pub(crate) fn keep_details(data: &[u8]) -> Option<Vec<u8>> {
    walk(data, true)
}

fn walk(data: &[u8], keep: bool) -> Option<Vec<u8>> {
    if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        png(data, keep)
    } else if data.starts_with(&[0xFF, 0xD8, 0xFF]) {
        jpeg(data, keep)
    } else if data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a") {
        gif(data, keep)
    } else if data.len() >= 12 && data.starts_with(b"RIFF") && &data[8..12] == b"WEBP" {
        webp(data, keep)
    } else {
        None
    }
}

/// Whether a WebP picture moves (`VP8X` with its animation flag). WeMailIt
/// cannot read the size of a moving WebP picture without decoding it, so one
/// is never put in the text.
pub(crate) fn moving_webp(data: &[u8]) -> bool {
    data.len() > 20
        && data.starts_with(b"RIFF")
        && data.get(8..12) == Some(b"WEBP".as_slice())
        && data.get(12..16) == Some(b"VP8X".as_slice())
        && data[20] & 0x02 != 0
}

fn step(steps: &mut u32) -> Option<()> {
    *steps += 1;
    (*steps <= MAX_STEPS).then_some(())
}

fn be16(d: &[u8], at: usize) -> Option<usize> {
    let b = d.get(at..at.checked_add(2)?)?;
    Some(usize::from(u16::from_be_bytes([b[0], b[1]])))
}

fn be32(d: &[u8], at: usize) -> Option<usize> {
    let b = d.get(at..at.checked_add(4)?)?;
    usize::try_from(u32::from_be_bytes([b[0], b[1], b[2], b[3]])).ok()
}

fn le32(d: &[u8], at: usize) -> Option<usize> {
    let b = d.get(at..at.checked_add(4)?)?;
    usize::try_from(u32::from_le_bytes([b[0], b[1], b[2], b[3]])).ok()
}

// ------------------------------------------------------------------- JPEG

/// The Exif orientation (1 to 8) in an `APP1` payload, if it holds one.
fn exif_orientation(payload: &[u8]) -> Option<u16> {
    let tiff = payload.strip_prefix(b"Exif\0\0")?;
    let little = match tiff.get(0..2)? {
        b"II" => true,
        b"MM" => false,
        _ => return None,
    };
    let u16_at = |at: usize| -> Option<u16> {
        let b = tiff.get(at..at.checked_add(2)?)?;
        Some(if little {
            u16::from_le_bytes([b[0], b[1]])
        } else {
            u16::from_be_bytes([b[0], b[1]])
        })
    };
    let u32_at = |at: usize| -> Option<usize> {
        let b = tiff.get(at..at.checked_add(4)?)?;
        let v = if little {
            u32::from_le_bytes([b[0], b[1], b[2], b[3]])
        } else {
            u32::from_be_bytes([b[0], b[1], b[2], b[3]])
        };
        usize::try_from(v).ok()
    };
    if u16_at(2)? != 42 {
        return None;
    }
    let ifd = u32_at(4)?;
    let count = usize::from(u16_at(ifd)?).min(1000);
    for i in 0..count {
        let entry = ifd.checked_add(2)?.checked_add(i.checked_mul(12)?)?;
        // Orientation: SHORT, one value, in the entry itself.
        if u16_at(entry)? == 0x0112 && u16_at(entry + 2)? == 3 && u32_at(entry + 4)? == 1 {
            let value = u16_at(entry + 8)?;
            return (1..=8).contains(&value).then_some(value);
        }
    }
    None
}

/// An `APP1` segment with an Exif block holding only `orientation`.
fn orientation_segment(orientation: u16) -> Vec<u8> {
    let mut tiff = Vec::with_capacity(26);
    tiff.extend_from_slice(b"MM\0\x2A\0\0\0\x08"); // big-endian, IFD0 at 8
    tiff.extend_from_slice(&1u16.to_be_bytes()); // one entry
    tiff.extend_from_slice(&0x0112u16.to_be_bytes()); // Orientation
    tiff.extend_from_slice(&3u16.to_be_bytes()); // SHORT
    tiff.extend_from_slice(&1u32.to_be_bytes()); // one value
    tiff.extend_from_slice(&orientation.to_be_bytes());
    tiff.extend_from_slice(&[0, 0]);
    tiff.extend_from_slice(&0u32.to_be_bytes()); // no next IFD
    let len = 2 + 6 + tiff.len();
    let mut out = vec![0xFF, 0xE1];
    out.extend_from_slice(&u16::try_from(len).unwrap_or(0).to_be_bytes());
    out.extend_from_slice(b"Exif\0\0");
    out.extend_from_slice(&tiff);
    out
}

/// Whether a JPEG segment with this marker and payload is kept.
fn jpeg_keeps(marker: u8, payload: &[u8]) -> bool {
    match marker {
        0xE0 => payload.starts_with(b"JFIF\0"),
        0xE2 => payload.starts_with(b"ICC_PROFILE\0"),
        0xEE => payload.starts_with(b"Adobe"),
        0xE1 | 0xE3..=0xED | 0xEF | 0xFE => false,
        _ => true,
    }
}

/// The fixed fields of a `JFIF` `APP0` payload: identifier, version, units
/// and densities, then the thumbnail's width and height.
const JFIF_FIXED: usize = 14;

/// A `JFIF` `APP0` segment without its thumbnail (written as 0 × 0).
fn jfif_without_thumbnail(payload: &[u8]) -> Option<Vec<u8>> {
    let fixed = payload.get(..JFIF_FIXED - 2)?;
    let mut out = vec![0xFF, 0xE0];
    out.extend_from_slice(&u16::try_from(JFIF_FIXED + 2).ok()?.to_be_bytes());
    out.extend_from_slice(fixed);
    out.extend_from_slice(&[0, 0]);
    Some(out)
}

fn jpeg(d: &[u8], keep: bool) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(d.len());
    out.extend_from_slice(&[0xFF, 0xD8]);
    let mut orientation = None;
    // Where the orientation block goes: after a leading JFIF APP0, else
    // right after the start of the image.
    let mut insert_at = out.len();
    let mut first = true;
    let mut at = 2usize;
    let mut steps = 0;
    loop {
        step(&mut steps)?;
        if *d.get(at)? != 0xFF {
            return None;
        }
        while *d.get(at)? == 0xFF {
            at = at.checked_add(1)?;
        }
        let marker = *d.get(at)?;
        at = at.checked_add(1)?;
        match marker {
            0x01 | 0xD0..=0xD7 => {
                out.extend_from_slice(&[0xFF, marker]);
                continue;
            }
            0xD8 => return None,
            0xD9 => {
                out.extend_from_slice(&[0xFF, 0xD9]);
                break;
            }
            _ => {}
        }
        let len = be16(d, at)?;
        if len < 2 {
            return None;
        }
        let end = at.checked_add(len)?;
        let payload = d.get(at + 2..end)?;
        if marker == 0xE1 && orientation.is_none() && !keep {
            orientation = exif_orientation(payload);
        }
        if !keep && marker == 0xE0 && payload.starts_with(b"JFIF\0") {
            out.extend_from_slice(&jfif_without_thumbnail(payload)?);
            if first {
                insert_at = out.len();
            }
        } else if keep || jpeg_keeps(marker, payload) {
            out.extend_from_slice(&[0xFF, marker]);
            out.extend_from_slice(d.get(at..end)?);
            if first && marker == 0xE0 {
                insert_at = out.len();
            }
        }
        first = false;
        at = end;
        if marker == 0xDA {
            // Entropy-coded data, up to the next marker that is not a
            // stuffed byte (FF 00) or a restart marker.
            let start = at;
            loop {
                let b = *d.get(at)?;
                if b == 0xFF {
                    let next = *d.get(at.checked_add(1)?)?;
                    if next != 0x00 && !(0xD0..=0xD7).contains(&next) && next != 0xFF {
                        break;
                    }
                    at = at.checked_add(if next == 0xFF { 1 } else { 2 })?;
                } else {
                    at = at.checked_add(1)?;
                }
            }
            out.extend_from_slice(d.get(start..at)?);
        }
    }
    if let Some(value) = orientation.filter(|v| *v != 1) {
        let segment = orientation_segment(value);
        out.splice(insert_at..insert_at, segment);
    }
    Some(out)
}

// -------------------------------------------------------------------- PNG

/// Ancillary PNG chunks that are kept: none of them holds text, a time or
/// metadata.
const PNG_KEPT: &[&[u8; 4]] = &[
    b"tRNS", b"cHRM", b"gAMA", b"iCCP", b"sBIT", b"sRGB", b"cICP", b"mDCV", b"cLLI", b"bKGD",
    b"hIST", b"pHYs", b"sPLT", b"acTL", b"fcTL", b"fdAT",
];

/// Critical PNG chunks (an image cannot be shown without understanding them).
const PNG_CRITICAL: &[&[u8; 4]] = &[b"IHDR", b"PLTE", b"IDAT", b"IEND"];

fn png(d: &[u8], keep: bool) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(d.len());
    out.extend_from_slice(&d[..8]);
    let mut at = 8usize;
    let mut steps = 0;
    let mut first = true;
    loop {
        step(&mut steps)?;
        let len = be32(d, at)?;
        let kind: [u8; 4] = d.get(at + 4..at + 8)?.try_into().ok()?;
        let end = at.checked_add(12)?.checked_add(len)?;
        let chunk = d.get(at..end)?;
        if first && &kind != b"IHDR" {
            return None;
        }
        first = false;
        let critical = kind[0].is_ascii_uppercase();
        if PNG_CRITICAL.contains(&&kind) || PNG_KEPT.contains(&&kind) || (keep && !critical) {
            out.extend_from_slice(chunk);
        } else if critical {
            return None;
        }
        at = end;
        if &kind == b"IEND" {
            return Some(out);
        }
    }
}

// ------------------------------------------------------------------- WebP

const WEBP_KEPT: &[&[u8; 4]] = &[
    b"VP8 ", b"VP8L", b"VP8X", b"ALPH", b"ANIM", b"ANMF", b"ICCP",
];

fn webp(d: &[u8], keep: bool) -> Option<Vec<u8>> {
    let riff = le32(d, 4)?;
    let end_all = riff.checked_add(8)?;
    let body = d.get(..end_all)?;
    // A RIFF size under 4 leaves no room even for "WEBP".
    if body.len() < 12 {
        return None;
    }
    let mut out = Vec::with_capacity(body.len());
    out.extend_from_slice(&body[..12]);
    let mut at = 12usize;
    let mut steps = 0;
    let mut vp8x = None;
    let mut image = false;
    while at < body.len() {
        step(&mut steps)?;
        let kind: [u8; 4] = body.get(at..at + 4)?.try_into().ok()?;
        let len = le32(body, at + 4)?;
        let padded = len.checked_add(len & 1)?;
        let end = at.checked_add(8)?.checked_add(padded)?;
        // The last chunk may leave out its pad byte.
        let chunk = body.get(at..end.min(body.len()))?;
        if chunk.len() < 8 + len {
            return None;
        }
        if keep || WEBP_KEPT.contains(&&kind) {
            if &kind == b"VP8X" {
                vp8x = Some(out.len());
            }
            if matches!(&kind, b"VP8 " | b"VP8L" | b"ANMF") {
                image = true;
            }
            out.extend_from_slice(chunk);
            if chunk.len() < 8 + padded {
                out.push(0);
            }
        }
        at = end;
    }
    if !image {
        return None;
    }
    if let Some(place) = vp8x.filter(|_| !keep) {
        // Flags: bit 3 Exif, bit 2 XMP.
        let flags = out.get_mut(place + 8)?;
        *flags &= !0x0C;
    }
    let size = u32::try_from(out.len() - 8).ok()?;
    out[4..8].copy_from_slice(&size.to_le_bytes());
    Some(out)
}

// -------------------------------------------------------------------- GIF

fn gif(d: &[u8], keep: bool) -> Option<Vec<u8>> {
    let mut steps = 0u32;
    // Data sub-blocks from `at` to the empty one: where they end.
    let mut blocks_end = |mut at: usize| -> Option<usize> {
        loop {
            step(&mut steps)?;
            let size = usize::from(*d.get(at)?);
            at = at.checked_add(1)?;
            if size == 0 {
                return Some(at);
            }
            at = at.checked_add(size)?;
        }
    };
    let flags = *d.get(10)?;
    let mut at = 13usize;
    if flags & 0x80 != 0 {
        at = at.checked_add(3 << ((flags & 0x07) + 1))?;
    }
    let mut out = Vec::with_capacity(d.len());
    out.extend_from_slice(d.get(..at)?);
    let mut frames = 0u32;
    loop {
        match d.get(at) {
            Some(0x3B) | None => break,
            Some(0x21) => {
                let label = *d.get(at + 1)?;
                let end = blocks_end(at.checked_add(2)?)?;
                let kept = keep
                    || match label {
                        0xF9 => true,
                        0xFF => {
                            let id = d.get(at + 3..at + 14)?;
                            *d.get(at + 2)? == 11
                                && (id == b"NETSCAPE2.0"
                                    || id == b"ANIMEXTS1.0"
                                    || id == b"ICCRGBG1012")
                        }
                        _ => false,
                    };
                if kept {
                    out.extend_from_slice(d.get(at..end)?);
                }
                at = end;
            }
            Some(0x2C) => {
                let packed = *d.get(at + 9)?;
                let mut data = at.checked_add(10)?;
                if packed & 0x80 != 0 {
                    data = data.checked_add(3 << ((packed & 0x07) + 1))?;
                }
                let end = blocks_end(data.checked_add(1)?)?;
                out.extend_from_slice(d.get(at..end)?);
                frames += 1;
                at = end;
            }
            Some(_) => return None,
        }
    }
    if frames == 0 {
        return None;
    }
    out.push(0x3B);
    Some(out)
}
