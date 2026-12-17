//! Tests for pictures in the text: removing location and camera details per
//! format, the checks, and the `multipart/related` message.

use mail_parser::MessageParser;

use super::picture_details::{keep_details, moving_webp, remove_details};
use super::pictures::{
    check_pictures, new_content_id_ok, own_pictures_shown, picture_refusal, prepare_pictures,
    KeptPicture, OutgoingPicture, PictureProblem, MAX_PICTURES_IN_TEXT, MAX_PICTURE_BYTES,
};
use super::{compose, compose_draft, ComposeEnv, Draft, DraftHeaders, Threading};
use crate::error::Error;
use crate::model::EmailAddress;

const CID: &str = "0123456789abcdef0123456789abcdef@wemailit";

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

fn seg(marker: u8, payload: &[u8]) -> Vec<u8> {
    let len = u16::try_from(payload.len() + 2).unwrap();
    let mut out = vec![0xFF, marker];
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(payload);
    out
}

/// An Exif block (big-endian TIFF) with an orientation, a camera make, a
/// description and a GPS position: everything a phone writes that tells
/// where a photo was taken and with what.
pub(crate) fn exif_with_gps(orientation: u16) -> Vec<u8> {
    let entry = |tag: u16, kind: u16, count: u32, value: [u8; 4]| {
        let mut e = Vec::new();
        e.extend_from_slice(&tag.to_be_bytes());
        e.extend_from_slice(&kind.to_be_bytes());
        e.extend_from_slice(&count.to_be_bytes());
        e.extend_from_slice(&value);
        e
    };
    let mut t = b"MM\0\x2A\0\0\0\x08".to_vec();
    t.extend_from_slice(&4u16.to_be_bytes());
    t.extend(entry(0x010E, 2, 18, 74u32.to_be_bytes()));
    t.extend(entry(0x010F, 2, 12, 62u32.to_be_bytes()));
    let o = orientation.to_be_bytes();
    t.extend(entry(0x0112, 3, 1, [o[0], o[1], 0, 0]));
    t.extend(entry(0x8825, 4, 1, 92u32.to_be_bytes()));
    t.extend_from_slice(&0u32.to_be_bytes());
    assert_eq!(t.len(), 62);
    t.extend_from_slice(b"CameraMaker\0");
    t.extend_from_slice(b"SECRET-HOME-51.5N\0");
    assert_eq!(t.len(), 92);
    t.extend_from_slice(&2u16.to_be_bytes());
    t.extend(entry(0x0001, 2, 2, *b"N\0\0\0"));
    t.extend(entry(0x0002, 5, 3, 122u32.to_be_bytes()));
    t.extend_from_slice(&0u32.to_be_bytes());
    assert_eq!(t.len(), 122);
    for v in [51u32, 1, 30, 1, 7, 1] {
        t.extend_from_slice(&v.to_be_bytes());
    }
    let mut out = b"Exif\0\0".to_vec();
    out.extend(t);
    out
}

const JFIF: &[u8] = b"JFIF\0\x01\x01\0\0\x01\0\x01\0\0";
const ICC: &[u8] = b"ICC_PROFILE\0\x01\x01profile";
const ENTROPY: &[u8] = &[0x12, 0xFF, 0x00, 0x34, 0xFF, 0xD0, 0x56];

/// The coding segments of a 2 x 3 JPEG: quantisation table, frame header,
/// Huffman table, scan and its data (with a stuffed byte and a restart
/// marker).
fn jpeg_coding() -> Vec<u8> {
    let mut out = Vec::new();
    let mut dqt = vec![0u8];
    dqt.extend([1u8; 64]);
    out.extend(seg(0xDB, &dqt));
    out.extend(seg(0xC0, &[8, 0, 3, 0, 2, 1, 1, 0x11, 0]));
    out.extend(seg(
        0xC4,
        &[0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 5],
    ));
    out.extend(seg(0xDA, &[1, 1, 0, 0, 63, 0]));
    out.extend_from_slice(ENTROPY);
    out
}

/// A JPEG as a phone writes it: Exif with GPS, XMP, IPTC, an ICC profile,
/// MPF, a comment, and a trailer after the end of the image.
pub(crate) fn phone_jpeg(orientation: u16) -> Vec<u8> {
    let mut out = vec![0xFF, 0xD8];
    out.extend(seg(0xE0, JFIF));
    out.extend(seg(0xE1, &exif_with_gps(orientation)));
    out.extend(seg(
        0xE1,
        b"http://ns.adobe.com/xap/1.0/\0<x:xmpmeta>SECRET-XMP-PLACE</x:xmpmeta>",
    ));
    out.extend(seg(0xED, b"Photoshop 3.0\0SECRET-IPTC-CITY"));
    out.extend(seg(0xE2, ICC));
    out.extend(seg(0xE2, b"MPF\0SECRET-MPF"));
    out.extend(seg(0xFE, b"SECRET-COMMENT serial 1234"));
    out.extend(jpeg_coding());
    out.extend_from_slice(&[0xFF, 0xD9]);
    out.extend_from_slice(b"SECRET-TRAILER");
    out
}

fn assert_no_secrets(data: &[u8]) {
    for secret in [
        &b"SECRET"[..],
        b"CameraMaker",
        b"Exif\0\0MM\0\x2A\0\0\0\x08\0\x04",
        b"xmpmeta",
        b"Photoshop",
        b"MPF\0",
    ] {
        assert!(
            !contains(data, secret),
            "{:?} is still in the picture",
            String::from_utf8_lossy(secret)
        );
    }
}

// ------------------------------------------------------------- per format

#[test]
fn jpeg_location_and_camera_details_are_removed_and_the_image_kept() {
    let cleaned = remove_details(&phone_jpeg(6)).unwrap();
    assert_no_secrets(&cleaned);
    // Kept byte for byte: JFIF, the orientation alone, the ICC profile and
    // every coding segment with the image data.
    let mut expected = vec![0xFF, 0xD8];
    expected.extend(seg(0xE0, JFIF));
    expected.extend(seg(
        0xE1,
        b"Exif\0\0MM\0\x2A\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06\0\0\0\0\0\0",
    ));
    expected.extend(seg(0xE2, ICC));
    expected.extend(jpeg_coding());
    expected.extend_from_slice(&[0xFF, 0xD9]);
    assert_eq!(cleaned, expected);
    assert_eq!(crate::html::image::declared(&cleaned), Some((2, 3)));
    // Running it again changes nothing.
    assert_eq!(remove_details(&cleaned).unwrap(), cleaned);
}

#[test]
fn jpeg_without_a_turn_gets_no_exif_at_all() {
    let cleaned = remove_details(&phone_jpeg(1)).unwrap();
    assert!(!contains(&cleaned, b"Exif"));
    assert_no_secrets(&cleaned);
}

#[test]
fn jpeg_that_cannot_be_walked_is_refused() {
    let whole = phone_jpeg(6);
    // Cut inside the image data: no end-of-image marker.
    assert_eq!(remove_details(&whole[..whole.len() - 20]), None);
    // A segment length running past the end.
    let mut bad = vec![0xFF, 0xD8, 0xFF, 0xE1, 0xFF, 0xFF, b'E'];
    bad.extend_from_slice(b"xif");
    assert_eq!(remove_details(&bad), None);
    // A second start of image.
    let mut twice = vec![0xFF, 0xD8, 0xFF, 0xD8];
    twice.extend(jpeg_coding());
    assert_eq!(remove_details(&twice), None);
}

fn chunk(kind: &[u8], data: &[u8]) -> Vec<u8> {
    let mut out = u32::try_from(data.len()).unwrap().to_be_bytes().to_vec();
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    out.extend_from_slice(&[1, 2, 3, 4]);
    out
}

fn png_parts() -> (Vec<u8>, Vec<u8>, Vec<u8>, Vec<u8>) {
    let sig = b"\x89PNG\r\n\x1a\n".to_vec();
    let ihdr = chunk(b"IHDR", &[0, 0, 0, 2, 0, 0, 0, 3, 8, 6, 0, 0, 0]);
    let idat = chunk(b"IDAT", b"compressed pixels");
    let iend = chunk(b"IEND", b"");
    (sig, ihdr, idat, iend)
}

#[test]
fn png_text_exif_and_time_chunks_are_removed() {
    let (sig, ihdr, idat, iend) = png_parts();
    let phys = chunk(b"pHYs", &[0, 0, 11, 19, 0, 0, 11, 19, 1]);
    let mut png = sig.clone();
    png.extend(&ihdr);
    png.extend(chunk(b"tEXt", b"Location\0SECRET-PNG-PLACE"));
    png.extend(chunk(b"iTXt", b"XML:com.adobe.xmp\0\0\0\0\0SECRET-XMP"));
    png.extend(chunk(b"zTXt", b"Comment\0\0SECRET-Z"));
    png.extend(chunk(b"eXIf", b"MM\0\x2ASECRET-EXIF"));
    png.extend(chunk(b"tIME", &[7, 233, 1, 1, 0, 0, 0]));
    png.extend(&phys);
    png.extend(&idat);
    png.extend(&iend);
    png.extend_from_slice(b"SECRET-AFTER-END");
    let cleaned = remove_details(&png).unwrap();
    assert_no_secrets(&cleaned);
    let mut expected = sig;
    expected.extend(ihdr);
    expected.extend(phys);
    expected.extend(idat);
    expected.extend(iend);
    assert_eq!(cleaned, expected);
}

#[test]
fn png_with_an_unknown_critical_chunk_or_cut_short_is_refused() {
    let (sig, ihdr, idat, iend) = png_parts();
    let mut odd = sig.clone();
    odd.extend(&ihdr);
    odd.extend(chunk(b"ABCD", b"?"));
    odd.extend(&idat);
    odd.extend(&iend);
    assert_eq!(remove_details(&odd), None);
    let mut cut = sig;
    cut.extend(ihdr);
    cut.extend(idat);
    assert_eq!(remove_details(&cut), None, "no IEND");
}

fn riff(kind: &[u8], data: &[u8]) -> Vec<u8> {
    let mut out = kind.to_vec();
    out.extend_from_slice(&u32::try_from(data.len()).unwrap().to_le_bytes());
    out.extend_from_slice(data);
    if data.len() % 2 == 1 {
        out.push(0);
    }
    out
}

fn webp_of(chunks: &[Vec<u8>]) -> Vec<u8> {
    let body: Vec<u8> = chunks.concat();
    let mut out = b"RIFF".to_vec();
    out.extend_from_slice(&u32::try_from(body.len() + 4).unwrap().to_le_bytes());
    out.extend_from_slice(b"WEBP");
    out.extend(body);
    out
}

#[test]
fn webp_exif_and_xmp_chunks_are_removed_and_the_flags_cleared() {
    let vp8x = |flags: u8| riff(b"VP8X", &[flags, 0, 0, 0, 1, 0, 0, 2, 0, 0]);
    let image = riff(b"VP8L", &[0x2F, 1, 0x80, 0, 0]);
    let webp = webp_of(&[
        vp8x(0x0C),
        image.clone(),
        riff(b"EXIF", b"MM\0\x2ASECRET-WEBP-GPS"),
        riff(b"XMP ", b"<x:xmpmeta>SECRET</x:xmpmeta>"),
    ]);
    let cleaned = remove_details(&webp).unwrap();
    assert_no_secrets(&cleaned);
    assert_eq!(cleaned, webp_of(&[vp8x(0), image]));
    // Without an image chunk there is nothing to send.
    assert_eq!(remove_details(&webp_of(&[vp8x(0)])), None);
}

#[test]
fn gif_comments_and_xmp_are_removed_and_the_loop_kept() {
    let mut head = b"GIF89a\x01\x00\x01\x00\x80\x00\x00".to_vec();
    head.extend_from_slice(&[0, 0, 0, 255, 255, 255]);
    let looping = b"\x21\xFF\x0BNETSCAPE2.0\x03\x01\x00\x00\x00".to_vec();
    let control = b"\x21\xF9\x04\x01\x00\x00\x00\x00".to_vec();
    let frame = b"\x2C\x00\x00\x00\x00\x01\x00\x01\x00\x00\x02\x02D\x01\x00".to_vec();
    let mut gif = head.clone();
    gif.extend_from_slice(b"\x21\xFE\x0ESECRET-COMMENT\x00");
    gif.extend_from_slice(b"\x21\xFF\x0BXMP DataXMP\x0ASECRET-XMP\x00");
    gif.extend(&looping);
    gif.extend(&control);
    gif.extend(&frame);
    gif.push(0x3B);
    let cleaned = remove_details(&gif).unwrap();
    assert_no_secrets(&cleaned);
    let mut expected = head;
    expected.extend(looping);
    expected.extend(control);
    expected.extend(frame);
    expected.push(0x3B);
    assert_eq!(cleaned, expected);
}

#[test]
fn a_webp_with_a_riff_size_under_four_is_refused_without_a_panic() {
    for size in 0u32..=3 {
        let mut d = b"RIFF".to_vec();
        d.extend_from_slice(&size.to_le_bytes());
        d.extend_from_slice(b"WEBPVP8L\x05\0\0\0\x2F\x01\x80\0\0");
        assert_eq!(remove_details(&d), None, "RIFF size {size}");
        assert_eq!(keep_details(&d), None, "RIFF size {size}");
    }
}

#[test]
fn the_thumbnail_inside_jfif_is_removed() {
    // A 2 x 1 thumbnail: six bytes of colour after the fixed fields.
    let mut jfif = JFIF[..12].to_vec();
    jfif.extend_from_slice(&[2, 1]);
    jfif.extend_from_slice(b"SECRET");
    let mut jpeg = vec![0xFF, 0xD8];
    jpeg.extend(seg(0xE0, &jfif));
    jpeg.extend(jpeg_coding());
    jpeg.extend_from_slice(&[0xFF, 0xD9]);
    let cleaned = remove_details(&jpeg).unwrap();
    assert_no_secrets(&cleaned);
    let mut expected = vec![0xFF, 0xD8];
    expected.extend(seg(0xE0, JFIF));
    expected.extend(jpeg_coding());
    expected.extend_from_slice(&[0xFF, 0xD9]);
    assert_eq!(cleaned, expected);
    // Too short to hold the fixed fields: refused.
    let mut short = vec![0xFF, 0xD8];
    short.extend(seg(0xE0, b"JFIF\0\x01"));
    short.extend(jpeg_coding());
    short.extend_from_slice(&[0xFF, 0xD9]);
    assert_eq!(remove_details(&short), None);
}

#[test]
fn the_gif_plain_text_extension_is_removed() {
    let mut head = b"GIF89a\x01\x00\x01\x00\x80\x00\x00".to_vec();
    head.extend_from_slice(&[0, 0, 0, 255, 255, 255]);
    let frame = b"\x2C\x00\x00\x00\x00\x01\x00\x01\x00\x00\x02\x02D\x01\x00".to_vec();
    let mut gif = head.clone();
    // Label 0x01: a 12-byte header block, then the text.
    gif.extend_from_slice(b"\x21\x01\x0C\0\0\0\0\x01\0\x01\0\x01\x01\x01\x00\x06SECRET\x00");
    gif.extend(&frame);
    gif.push(0x3B);
    let cleaned = remove_details(&gif).unwrap();
    assert_no_secrets(&cleaned);
    let mut expected = head;
    expected.extend(frame);
    expected.push(0x3B);
    assert_eq!(cleaned, expected);
}

#[test]
fn other_formats_are_never_cleaned() {
    // HEIC (ftyp box), TIFF, SVG, BMP: not pictures for the text.
    for data in [
        &b"\0\0\0\x18ftypheic\0\0\0\0mif1heic"[..],
        b"II*\0\x08\0\0\0",
        b"<svg xmlns='http://www.w3.org/2000/svg'/>",
        b"BM\x3a\0\0\0",
    ] {
        assert_eq!(remove_details(data), None);
    }
}

// ----------------------------------------------------------------- checks

fn picture(data: Vec<u8>) -> OutgoingPicture {
    OutgoingPicture {
        content_id: CID.into(),
        filename: "IMG_4021.jpg".into(),
        data,
        keep_details: false,
    }
}

fn html_for(cid: &str) -> String {
    format!("<p>Here:</p><img src=\"cid:{cid}\" alt=\"The harbour\">")
}

#[test]
fn new_content_ids_are_random_hex_at_wemailit() {
    assert!(new_content_id_ok(CID));
    for bad in [
        "0123456789ABCDEF0123456789abcdef@wemailit",
        "0123456789abcdef@wemailit",
        "0123456789abcdef0123456789abcdef@example.org",
        "0123456789abcdef0123456789abcdef",
        "../x@wemailit",
        "",
    ] {
        assert!(!new_content_id_ok(bad), "{bad}");
    }
}

#[test]
fn prepared_pictures_lose_their_details_unless_kept() {
    let html = html_for(CID);
    let out = prepare_pictures(Vec::new(), vec![picture(phone_jpeg(6))], Some(&html)).unwrap();
    assert_eq!(out.len(), 1);
    assert_no_secrets(&out[0].data);
    assert_eq!(out[0].filename, "IMG_4021.jpg");
    // Kept on purpose: the bytes are not touched.
    let kept = OutgoingPicture {
        keep_details: true,
        ..picture(phone_jpeg(6))
    };
    let out = prepare_pictures(Vec::new(), vec![kept], Some(&html)).unwrap();
    // Kept on purpose: every metadata block stays, but nothing after the end
    // of the image goes out.
    let whole = phone_jpeg(6);
    assert_eq!(out[0].data, whole[..whole.len() - b"SECRET-TRAILER".len()]);
    assert!(contains(&out[0].data, b"SECRET-HOME-51.5N"));
}

#[test]
fn a_picture_whose_details_are_kept_is_still_walked() {
    let html = html_for(CID);
    let whole = phone_jpeg(6);
    let cut = OutgoingPicture {
        keep_details: true,
        ..picture(whole[..whole.len() - 20].to_vec())
    };
    assert_eq!(
        problem_of(prepare_pictures(Vec::new(), vec![cut], Some(&html)).unwrap_err()),
        (false, 0, PictureProblem::DetailsNotRemoved)
    );
    // Data after a PNG's end is left out too; its text chunks stay.
    let (sig, ihdr, idat, iend) = png_parts();
    let mut png = sig;
    png.extend(&ihdr);
    png.extend(chunk(b"tEXt", b"Location\0Harbour"));
    png.extend(&idat);
    png.extend(&iend);
    let mut appended = png.clone();
    appended.extend_from_slice(b"SECRET-AFTER-END");
    assert_eq!(keep_details(&appended).unwrap(), png);
}

#[test]
fn a_moving_webp_picture_is_refused_as_moving() {
    let vp8x = riff(b"VP8X", &[0x02, 0, 0, 0, 1, 0, 0, 2, 0, 0]);
    let anim = riff(b"ANIM", &[0, 0, 0, 0, 0, 0]);
    let frame = riff(b"ANMF", &[0; 20]);
    let moving = webp_of(&[vp8x, anim, frame]);
    assert!(moving_webp(&moving));
    let html = html_for(CID);
    assert_eq!(
        problem_of(prepare_pictures(Vec::new(), vec![picture(moving)], Some(&html)).unwrap_err()),
        (false, 0, PictureProblem::Moving)
    );
    let (_, field) = picture_refusal(false, 0, PictureProblem::Moving, "keptPictures");
    assert_eq!(field.code, "not_allowed");
    assert!(field.message.contains("Moving WebP"));
}

#[test]
fn a_picture_the_text_shows_but_the_request_lacks_is_refused() {
    const OTHER: &str = "fedcba9876543210fedcba9876543210@wemailit";
    let both = format!("{}<img src=\"cid:{OTHER}\">", html_for(CID));
    assert_eq!(
        own_pictures_shown(&both),
        vec![CID.to_owned(), OTHER.to_owned()]
    );
    // One of the two pictures was left out of the request: never lost silently.
    assert_eq!(
        problem_of(
            prepare_pictures(Vec::new(), vec![picture(phone_jpeg(1))], Some(&both)).unwrap_err()
        ),
        (false, 0, PictureProblem::Missing)
    );
    // No picture at all in the request, but the text shows one.
    assert_eq!(
        problem_of(prepare_pictures(Vec::new(), Vec::new(), Some(&both)).unwrap_err()),
        (false, 0, PictureProblem::Missing)
    );
    // Another program's Content-ID is not WeMailIt's own: not checked here.
    let foreign = "<img src=\"cid:part1.abc@example.org\">";
    let prepared = prepare_pictures(Vec::new(), Vec::new(), Some(foreign)).unwrap();
    assert_eq!(prepared.len(), 0);
    let (_, field) = picture_refusal(false, 0, PictureProblem::Missing, "keptPictures");
    assert_eq!(field.field, "pictures");
    assert_eq!(field.code, "not_found");
}

fn problem_of(err: Error) -> (bool, usize, PictureProblem) {
    match err {
        Error::PictureRefused {
            kept,
            place,
            problem,
        } => (kept, place, problem),
        other => panic!("{other:?}"),
    }
}

#[test]
fn pictures_that_cannot_go_in_the_text_are_refused_with_their_place() {
    let html = html_for(CID);
    let refuse = |p: OutgoingPicture, html: Option<&str>| {
        problem_of(prepare_pictures(Vec::new(), vec![p], html).unwrap_err())
    };
    // HEIC and SVG are not put in the text.
    assert_eq!(
        refuse(picture(b"\0\0\0\x18ftypheic....".to_vec()), Some(&html)),
        (false, 0, PictureProblem::NotPicture)
    );
    assert_eq!(
        refuse(picture(b"<svg onload='x'/>".to_vec()), Some(&html)),
        (false, 0, PictureProblem::NotPicture)
    );
    // A JPEG whose details cannot be removed is never sent with them.
    let whole = phone_jpeg(6);
    assert_eq!(
        refuse(picture(whole[..whole.len() - 20].to_vec()), Some(&html)),
        (false, 0, PictureProblem::DetailsNotRemoved)
    );
    // The HTML does not show it.
    assert_eq!(
        refuse(picture(phone_jpeg(1)), Some("<p>no picture</p>")),
        (false, 0, PictureProblem::NotInText)
    );
    // No HTML at all.
    assert_eq!(
        refuse(picture(phone_jpeg(1)), None),
        (false, 0, PictureProblem::NoHtml)
    );
    // A Content-ID the composer does not make.
    let other = OutgoingPicture {
        content_id: "image001.png@01D2".into(),
        ..picture(phone_jpeg(1))
    };
    assert_eq!(
        refuse(other, Some("<img src=\"cid:image001.png@01D2\">")),
        (false, 0, PictureProblem::ContentId)
    );
    // A header declaring a picture too large to put in the text.
    let mut huge = vec![0xFF, 0xD8];
    huge.extend(seg(0xC0, &[8, 0x60, 0, 0x60, 0, 1, 1, 0x11, 0]));
    assert_eq!(
        refuse(picture(huge), Some(&html)),
        (false, 0, PictureProblem::TooManyPixels)
    );
    // Twice the same id.
    let err = prepare_pictures(
        Vec::new(),
        vec![picture(phone_jpeg(1)), picture(phone_jpeg(1))],
        Some(&html),
    )
    .unwrap_err();
    assert_eq!(problem_of(err), (false, 1, PictureProblem::Duplicate));
}

#[test]
fn the_cheap_checks_count_size_and_need_html() {
    let base = Draft {
        html: Some(html_for(CID)),
        ..Draft::default()
    };
    let too_many = Draft {
        kept_pictures: (0..=u32::try_from(MAX_PICTURES_IN_TEXT).unwrap())
            .map(|index| KeptPicture {
                index,
                keep_details: false,
            })
            .collect(),
        ..base.clone()
    };
    assert_eq!(
        problem_of(check_pictures(&too_many).unwrap_err()).2,
        PictureProblem::TooMany
    );
    let large = Draft {
        pictures: vec![picture(vec![0; MAX_PICTURE_BYTES + 1])],
        ..base.clone()
    };
    assert_eq!(
        problem_of(check_pictures(&large).unwrap_err()),
        (false, 0, PictureProblem::TooLarge)
    );
    let plain = Draft {
        html: None,
        pictures: vec![picture(phone_jpeg(1))],
        ..base.clone()
    };
    assert_eq!(
        problem_of(check_pictures(&plain).unwrap_err()).2,
        PictureProblem::NoHtml
    );
    let twice = Draft {
        kept_pictures: vec![KeptPicture::default(), KeptPicture::default()],
        ..base
    };
    assert_eq!(
        problem_of(check_pictures(&twice).unwrap_err()),
        (true, 1, PictureProblem::Duplicate)
    );
}

#[test]
fn refusals_are_worded_alike_for_hosts() {
    let (too_large, field) = picture_refusal(false, 2, PictureProblem::TooLarge, "keptPictures");
    assert!(too_large);
    assert_eq!(field.field, "pictures[2]");
    assert_eq!(field.code, "too_large");
    let (too_large, field) =
        picture_refusal(true, 0, PictureProblem::NotFound, "draft.keptPictures");
    assert!(!too_large);
    assert_eq!(field.field, "draft.keptPictures[0]");
    assert_eq!(field.code, "kept_file_missing");
    let (_, field) = picture_refusal(false, 0, PictureProblem::DetailsNotRemoved, "x");
    assert_eq!(field.code, "details_not_removed");
    assert!(field.message.contains("location"));
    let (too_large, field) = picture_refusal(false, 51, PictureProblem::TooMany, "x");
    assert!(too_large);
    assert_eq!(field.field, "pictures");
}

// ---------------------------------------------------------------- the MIME

fn env() -> ComposeEnv {
    ComposeEnv {
        date: 1_700_000_000,
        unique: "00112233445566778899aabbccddeeff".into(),
    }
}

fn me() -> EmailAddress {
    EmailAddress {
        name: Some("Dana Reyes".into()),
        address: "dana@example.org".into(),
    }
}

fn picture_draft() -> Draft {
    let html = html_for(CID);
    let pictures = prepare_pictures(Vec::new(), vec![picture(phone_jpeg(6))], Some(&html)).unwrap();
    Draft {
        to: vec![EmailAddress {
            name: None,
            address: "sam@example.org".into(),
        }],
        subject: "Harbour".into(),
        text: "Here:\n[Picture: The harbour]".into(),
        html: Some(html),
        pictures,
        attachments: vec![super::OutgoingAttachment {
            filename: "plan.pdf".into(),
            content_type: "application/pdf".into(),
            data: b"%PDF-1.4".to_vec(),
        }],
        ..Draft::default()
    }
}

/// The message's structure and its picture part.
fn assert_related(raw: &[u8]) {
    let text = String::from_utf8_lossy(raw);
    assert!(text.contains("multipart/mixed"));
    assert!(text.contains("multipart/alternative"));
    assert!(text.contains("Content-Type: multipart/related;\r\n type=\"text/html\""));
    assert!(text.contains(&format!("Content-ID: <{CID}>")));
    assert!(text.contains("Content-Disposition: inline; filename=\"IMG_4021.jpg\""));
    assert!(text.contains("Content-Type: image/jpeg; name=\"IMG_4021.jpg\""));
    let message = MessageParser::new().parse(raw).unwrap();
    let html = message.body_html(0).unwrap();
    assert!(html.contains(&format!("cid:{CID}")));
    // The picture is a part with that Content-ID; its decoded bytes carry no
    // location or camera details, and are the cleaned JPEG.
    let part = message
        .attachments()
        .find(|p| p.content_id() == Some(CID))
        .expect("the picture part");
    assert!(part.is_inline());
    let data = part.decoded();
    assert_no_secrets(&data);
    assert_eq!(&*data, remove_details(&phone_jpeg(6)).unwrap().as_slice());
    // The file is still an ordinary attachment.
    assert!(message
        .attachments()
        .any(|p| p.attachment_name() == Some("plan.pdf") && !p.is_inline()));
    // Nowhere in the message, encoded or not.
    assert!(!text.contains("SECRET"));
}

#[test]
fn a_sent_message_carries_its_pictures_in_multipart_related() {
    let composed = compose(&picture_draft(), &me(), &Threading::default(), &env()).unwrap();
    assert_related(&composed.raw);
    // The HTML comes first in the related part, then the picture.
    let text = String::from_utf8_lossy(&composed.raw);
    let related = text.find("multipart/related").unwrap();
    let html = text[related..].find("text/html").unwrap();
    let pic = text[related..].find("image/jpeg").unwrap();
    assert!(html < pic);
}

#[test]
fn a_saved_draft_carries_its_pictures_the_same_way() {
    let composed = compose_draft(
        &picture_draft(),
        &me(),
        &Threading::default(),
        &env(),
        &DraftHeaders {
            draft_id: "0123456789abcdef0123456789abcdef".into(),
            revision: 1,
            forwarded: None,
            send_at: None,
        },
    )
    .unwrap();
    assert_related(&composed.sent_copy);
}

#[test]
fn without_pictures_the_message_has_no_related_part() {
    let draft = Draft {
        pictures: Vec::new(),
        ..picture_draft()
    };
    let composed = compose(&draft, &me(), &Threading::default(), &env()).unwrap();
    assert!(!String::from_utf8_lossy(&composed.raw).contains("multipart/related"));
}
