//! Image dimensions from headers: an embedded image is kept only when its
//! header can be read and declares a size a browser can decode cheaply.
//!
//! Byte limits alone do not bound decoding: a few hundred bytes can declare a
//! 65 535 × 65 535 picture or thousands of animation frames. Every reader here
//! walks at most the bytes it is given (already capped by the image byte
//! limit) and at most [`MAX_STEPS`] blocks, chunks or segments, never
//! allocates, uses checked arithmetic, and refuses anything it cannot parse.

/// Most pixels in one image (or one animation frame's canvas).
pub(crate) const MAX_PIXELS: u64 = 40_000_000;

/// Longest side, in pixels.
pub(crate) const MAX_SIDE: u32 = 8192;

/// Most frames in an animated GIF or PNG.
pub(crate) const MAX_FRAMES: u32 = 100;

/// Most pixels in all frames of an animation together.
pub(crate) const MAX_ANIMATION_PIXELS: u64 = 4 * MAX_PIXELS;

/// Most pixels of all images embedded in one message together (each counted
/// as [`pixels`] gives it, once per `<img>` that shows it).
pub(crate) const MAX_MESSAGE_PIXELS: u64 = 100_000_000;

/// Most blocks (GIF data sub-blocks and extension blocks), chunks (PNG,
/// WebP) or segments (JPEG) walked in one image; more refuses it. An encoder
/// writes GIF data in sub-blocks of 255 bytes, so even a 64 MiB image needs
/// fewer; a file of 1-byte sub-blocks is refused instead of walked.
pub(crate) const MAX_STEPS: u32 = 300_000;

/// Whether `data` (already known to be PNG, JPEG, GIF or WebP by its
/// signature) declares a size within the limits; `false` when its header
/// cannot be parsed.
#[cfg(test)]
pub(crate) fn fits(data: &[u8]) -> bool {
    pixels(data).is_some()
}

/// The pixels a browser decodes for `data` (all frames of an animation
/// together, at least the canvas), when its header can be read and declares a
/// size within the limits; `None` otherwise.
pub(crate) fn pixels(data: &[u8]) -> Option<u64> {
    let (w, h, pixels) = if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        png(data)
    } else if data.starts_with(&[0xFF, 0xD8]) {
        jpeg(data).map(|(w, h)| (w, h, 0))
    } else if data.starts_with(b"GIF8") {
        gif(data)
    } else if data.starts_with(b"RIFF") {
        webp(data).map(|(w, h)| (w, h, 0))
    } else {
        None
    }?;
    if !within(w, h) {
        return None;
    }
    Some(pixels.max(u64::from(w) * u64::from(h)))
}

/// What the header of a picture says, for the list of pictures in a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Inspected {
    /// Readable and within the limits: width and height.
    Fits(u32, u32),
    /// Readable but larger than [`MAX_PIXELS`] or [`MAX_SIDE`]: width and height.
    TooBig(u32, u32),
    /// Not a readable picture (or too many frames).
    Unreadable,
}

/// Reads `data`'s header: whether it fits the limits, is too big (with the
/// size it declares) or cannot be read.
pub(crate) fn inspect(data: &[u8]) -> Inspected {
    if pixels(data).is_some() {
        if let Some((w, h)) = declared(data) {
            return Inspected::Fits(w, h);
        }
    }
    match declared(data) {
        Some((w, h)) if w > 0 && h > 0 && !within(w, h) => Inspected::TooBig(w, h),
        _ => Inspected::Unreadable,
    }
}

/// The width and height the header declares, without the limits.
pub(crate) fn declared(d: &[u8]) -> Option<(u32, u32)> {
    if d.starts_with(b"\x89PNG\r\n\x1a\n") {
        if d.get(12..16)? != b"IHDR" {
            return None;
        }
        Some((be32(d, 16)?, be32(d, 20)?))
    } else if d.starts_with(&[0xFF, 0xD8]) {
        jpeg(d)
    } else if d.starts_with(b"GIF87a") || d.starts_with(b"GIF89a") {
        Some((le16(d, 6)?, le16(d, 8)?))
    } else if d.starts_with(b"RIFF") {
        webp(d)
    } else {
        None
    }
}

fn within(w: u32, h: u32) -> bool {
    w > 0
        && h > 0
        && w <= MAX_SIDE
        && h <= MAX_SIDE
        && u64::from(w)
            .checked_mul(u64::from(h))
            .is_some_and(|p| p <= MAX_PIXELS)
}

fn be16(d: &[u8], at: usize) -> Option<u32> {
    let b = d.get(at..at.checked_add(2)?)?;
    Some(u32::from(u16::from_be_bytes([b[0], b[1]])))
}

fn le16(d: &[u8], at: usize) -> Option<u32> {
    let b = d.get(at..at.checked_add(2)?)?;
    Some(u32::from(u16::from_le_bytes([b[0], b[1]])))
}

fn be32(d: &[u8], at: usize) -> Option<u32> {
    let b = d.get(at..at.checked_add(4)?)?;
    Some(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

fn le24(d: &[u8], at: usize) -> Option<u32> {
    let b = d.get(at..at.checked_add(3)?)?;
    Some(u32::from(b[0]) | u32::from(b[1]) << 8 | u32::from(b[2]) << 16)
}

/// Counts one step; `None` past [`MAX_STEPS`].
fn step(steps: &mut u32) -> Option<()> {
    *steps += 1;
    (*steps <= MAX_STEPS).then_some(())
}

/// PNG: the IHDR chunk first; an animation control chunk (APNG `acTL`) before
/// the image data may declare at most [`MAX_FRAMES`] frames. Width, height and
/// the pixels of all frames.
fn png(d: &[u8]) -> Option<(u32, u32, u64)> {
    if d.get(12..16)? != b"IHDR" || be32(d, 8)? != 13 {
        return None;
    }
    let (w, h) = (be32(d, 16)?, be32(d, 20)?);
    if !within(w, h) {
        return None;
    }
    let canvas = u64::from(w).checked_mul(u64::from(h))?;
    let mut pixels = canvas;
    // Walk the chunks up to the image data (length, type, data, CRC), or to
    // the end of the bytes: frames past them cannot be decoded anyway.
    let mut at = 8usize;
    let mut steps = 0;
    while at.checked_add(8)? <= d.len() {
        step(&mut steps)?;
        let len = usize::try_from(be32(d, at)?).ok()?;
        let kind = d.get(at + 4..at + 8)?;
        if kind == b"IDAT" {
            break;
        }
        if kind == b"acTL" {
            let frames = be32(d, at + 8)?;
            if frames == 0 || frames > MAX_FRAMES {
                return None;
            }
            pixels = u64::from(frames).checked_mul(canvas)?;
            if pixels > MAX_ANIMATION_PIXELS {
                return None;
            }
        }
        at = at.checked_add(12)?.checked_add(len)?;
    }
    Some((w, h, pixels))
}

/// JPEG: the first start-of-frame marker (any of the SOF0–SOF15 except DHT,
/// JPG and DAC), found by walking the marker segments.
fn jpeg(d: &[u8]) -> Option<(u32, u32)> {
    let mut at = 2usize;
    let mut steps = 0;
    loop {
        step(&mut steps)?;
        // Fill bytes: any number of 0xFF before the marker code.
        if *d.get(at)? != 0xFF {
            return None;
        }
        while *d.get(at)? == 0xFF {
            at = at.checked_add(1)?;
        }
        let marker = *d.get(at)?;
        at = at.checked_add(1)?;
        match marker {
            // Markers without a length.
            0x01 | 0xD0..=0xD7 => continue,
            // Start of scan or end of image before any frame header.
            0xD9 | 0xDA => return None,
            _ => {}
        }
        let len = usize::try_from(be16(d, at)?).ok()?;
        if len < 2 {
            return None;
        }
        if matches!(marker, 0xC0..=0xCF) && !matches!(marker, 0xC4 | 0xC8 | 0xCC) {
            // Length, precision, height, width.
            let h = be16(d, at.checked_add(3)?)?;
            let w = be16(d, at.checked_add(5)?)?;
            return Some((w, h));
        }
        at = at.checked_add(len)?;
    }
}

/// GIF: the logical screen size, and every frame (image descriptor) walked:
/// at most [`MAX_FRAMES`], each within the size limits, and at most
/// [`MAX_ANIMATION_PIXELS`] together. Width, height and the frames' pixels.
fn gif(d: &[u8]) -> Option<(u32, u32, u64)> {
    if !(d.starts_with(b"GIF87a") || d.starts_with(b"GIF89a")) {
        return None;
    }
    let (w, h) = (le16(d, 6)?, le16(d, 8)?);
    let flags = *d.get(10)?;
    let mut at = 13usize;
    if flags & 0x80 != 0 {
        at = at.checked_add(3 << ((flags & 0x07) + 1))?;
    }
    let mut frames = 0u32;
    let mut pixels = 0u64;
    let mut steps = 0u32;
    // Skips data sub-blocks (a size byte, then that many bytes) to the empty one.
    let mut skip_blocks = |mut at: usize| -> Option<usize> {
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
    loop {
        match d.get(at) {
            // The trailer, or the data ends (some encoders leave it out).
            Some(0x3B) | None => break,
            Some(0x21) => at = skip_blocks(at.checked_add(2)?)?,
            Some(0x2C) => {
                let (fw, fh) = (le16(d, at + 5)?, le16(d, at + 7)?);
                let packed = *d.get(at + 9)?;
                frames += 1;
                pixels = pixels.checked_add(u64::from(fw) * u64::from(fh))?;
                if frames > MAX_FRAMES
                    || !within(fw.max(1), fh.max(1))
                    || pixels > MAX_ANIMATION_PIXELS
                {
                    return None;
                }
                at = at.checked_add(10)?;
                if packed & 0x80 != 0 {
                    at = at.checked_add(3 << ((packed & 0x07) + 1))?;
                }
                // The LZW minimum code size, then the image data.
                at = skip_blocks(at.checked_add(1)?)?;
            }
            Some(_) => return None,
        }
    }
    (frames > 0).then_some((w, h, pixels))
}

/// WebP: the first chunk after the RIFF header: `VP8 ` (lossy), `VP8L`
/// (lossless) or `VP8X` (extended; refused when it says it is animated).
fn webp(d: &[u8]) -> Option<(u32, u32)> {
    if d.get(8..12)? != b"WEBP" {
        return None;
    }
    let kind = d.get(12..16)?;
    let data = 20usize;
    match kind {
        b"VP8 " => {
            // Frame tag (3 bytes), start code, then 14-bit width and height.
            if d.get(data + 3..data + 6)? != [0x9D, 0x01, 0x2A] {
                return None;
            }
            Some((le16(d, data + 6)? & 0x3FFF, le16(d, data + 8)? & 0x3FFF))
        }
        b"VP8L" => {
            if *d.get(data)? != 0x2F {
                return None;
            }
            let b = d.get(data + 1..data + 5)?;
            let bits = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
            Some(((bits & 0x3FFF) + 1, ((bits >> 14) & 0x3FFF) + 1))
        }
        b"VP8X" => {
            let flags = *d.get(data)?;
            if flags & 0x02 != 0 {
                return None;
            }
            // Animation chunks without the flag are refused too.
            let mut at = data + 10;
            let mut steps = 0;
            while at.checked_add(8)? <= d.len() {
                step(&mut steps)?;
                let chunk = d.get(at..at + 4)?;
                if chunk == b"ANIM" || chunk == b"ANMF" {
                    return None;
                }
                let b = d.get(at + 4..at + 8)?;
                let len = usize::try_from(u32::from_le_bytes([b[0], b[1], b[2], b[3]])).ok()?;
                at = at.checked_add(8)?.checked_add(len)?.checked_add(len & 1)?;
            }
            Some((
                le24(d, data + 4)?.checked_add(1)?,
                le24(d, data + 7)?.checked_add(1)?,
            ))
        }
        _ => None,
    }
}
