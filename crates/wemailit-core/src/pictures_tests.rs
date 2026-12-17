//! Pictures in mail: the list and its states, descriptions, the verified
//! sender rule (forged and look-alike headers included), names and the ZIP.

use base64::Engine as _;

use super::*;

/// A 1×1 PNG.
pub(crate) const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01\x08\x06\0\0\0\x1f\x15\xc4\x89\0\0\0\rIDATx\xdac\xf8\x0f\x00\x00\x01\x01\x00\x05\x18\xd8N\0\0\0\0IEND\xaeB`\x82";
/// A 1×1 GIF.
pub(crate) const GIF: &[u8] = b"GIF89a\x01\x00\x01\x00\x80\x00\x00\x00\x00\x00\xff\xff\xff!\xf9\x04\x01\x00\x00\x00\x00,\x00\x00\x00\x00\x01\x00\x01\x00\x00\x02\x02D\x01\x00;";
const SVG: &[u8] = b"<svg xmlns=\"http://www.w3.org/2000/svg\" onload=\"alert(1)\"/>";

/// A PNG header declaring `w` × `h`, padded to `len` bytes.
pub(crate) fn png_of(w: u32, h: u32, len: usize) -> Vec<u8> {
    let mut out = PNG[..16].to_vec();
    out.extend_from_slice(&w.to_be_bytes());
    out.extend_from_slice(&h.to_be_bytes());
    out.extend_from_slice(&PNG[24..]);
    out.resize(len.max(out.len()), 0);
    out
}

/// One related part: content type, Content-ID, file name, bytes.
pub(crate) struct Part<'a> {
    pub content_type: &'a str,
    pub cid: &'a str,
    pub name: Option<&'a str>,
    pub data: Vec<u8>,
}

/// A `multipart/related` message with `html` and `parts`, and the extra
/// header lines `headers` above everything.
pub(crate) fn message(headers: &str, html: &str, parts: &[Part<'_>]) -> Vec<u8> {
    let mut out = String::new();
    out.push_str(headers);
    out.push_str(
        "Subject: Pictures\r\nMIME-Version: 1.0\r\n\
         Content-Type: multipart/related; boundary=\"b\"\r\n\r\n\
         --b\r\nContent-Type: text/html; charset=utf-8\r\n\r\n",
    );
    out.push_str(html);
    out.push_str("\r\n");
    for part in parts {
        out.push_str("--b\r\nContent-Type: ");
        out.push_str(part.content_type);
        out.push_str("\r\nContent-Transfer-Encoding: base64\r\nContent-ID: <");
        out.push_str(part.cid);
        out.push_str(">\r\nContent-Disposition: inline");
        if let Some(name) = part.name {
            out.push_str("; filename=\"");
            out.push_str(name);
            out.push('"');
        }
        out.push_str("\r\n\r\n");
        let encoded = base64::engine::general_purpose::STANDARD.encode(&part.data);
        for line in encoded.as_bytes().chunks(76) {
            out.push_str(std::str::from_utf8(line).unwrap());
            out.push_str("\r\n");
        }
    }
    out.push_str("--b--\r\n");
    out.into_bytes()
}

const FROM: &str = "From: Harbor Photo Club <news@harbor.example>\r\n";

fn part<'a>(content_type: &'a str, cid: &'a str, data: Vec<u8>) -> Part<'a> {
    Part {
        content_type,
        cid,
        name: None,
        data,
    }
}

#[test]
fn pictures_are_listed_with_their_type_from_their_bytes_and_why_they_are_not_shown() {
    let html = r#"<p><img src="cid:logo" alt="Harbor Photo Club logo">
        <img src="cid:big1" alt=" Sunrise
        over	the harbour ">
        <img src="cid:huge"><img src="cid:svg"><img src="cid:bad"><img src="cid:wide">
        <img src="cid:liar"><img src="cid:broken"></p>"#;
    let raw = message(
        FROM,
        html,
        &[
            part("image/png", "logo", PNG.to_vec()),
            part("image/png", "big1", png_of(2400, 1440, 600)),
            part("image/gif", "huge", GIF.to_vec()),
            // Never a picture: SVG, bytes that are no picture.
            part("image/svg+xml", "svg", SVG.to_vec()),
            part("image/png", "bad", b"not a picture at all".to_vec()),
            part("image/png", "wide", png_of(9600, 6400, 100)),
            // Declared JPEG, really a PNG: not what it claims, so no picture.
            part("image/jpeg", "liar", PNG.to_vec()),
            // A PNG signature with nothing readable after it.
            part("image/png", "broken", b"\x89PNG\r\n\x1a\nnope".to_vec()),
            // Not a picture, and not an image type: not listed.
            part("application/pdf", "doc", b"%PDF-1.4".to_vec()),
        ],
    );
    // The display shows pictures up to 100 bytes, 150 together.
    let list = list_pictures(&raw, 100, 150, 1 << 20).unwrap();
    let states: Vec<_> = list.iter().map(|p| (p.kind, p.state)).collect();
    assert_eq!(
        states,
        vec![
            (PictureKind::Png, PictureState::Shown),
            (PictureKind::Png, PictureState::Large),
            (PictureKind::Gif, PictureState::Shown),
            (PictureKind::Png, PictureState::TooBig),
            (PictureKind::Png, PictureState::Unreadable),
        ]
    );
    assert_eq!(
        list[0].description.as_deref(),
        Some("Harbor Photo Club logo")
    );
    assert_eq!(
        list[1].description.as_deref(),
        Some("Sunrise over the harbour")
    );
    assert_eq!(list[2].description, None);
    assert_eq!((list[1].width, list[1].height), (Some(2400), Some(1440)));
    assert_eq!((list[3].width, list[3].height), (Some(9600), Some(6400)));
    assert_eq!(list[4].width, None);
    assert_eq!(list[0].filename, "picture-1.png");
    assert_eq!(list[2].filename, "picture-3.gif");
    assert_eq!(list[1].size, 600);
    // Indexes are the attachment indexes.
    assert_eq!(
        list.iter().map(|p| p.index).collect::<Vec<_>>(),
        [0, 1, 2, 5, 7]
    );
}

#[test]
fn a_part_whose_bytes_are_not_what_it_claims_is_neither_listed_nor_shown() {
    let raw = message(
        FROM,
        "<p><img src=cid:liar><img src=cid:ok><img src=cid:jpg></p>",
        &[
            part("image/gif", "liar", PNG.to_vec()),
            part("image/png", "ok", PNG.to_vec()),
            part("application/octet-stream", "jpg", PNG.to_vec()),
        ],
    );
    let list = list_pictures(&raw, 1 << 20, 1 << 20, 1 << 20).unwrap();
    assert_eq!(list.iter().map(|p| p.index).collect::<Vec<_>>(), [1]);
    // The display keeps to the same rule: one picture in the frame.
    let limits = crate::engine::EngineLimits::default().html_limits();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    let prepared = crate::mime::prepare_html(&raw, limits, deadline).unwrap();
    match prepared {
        crate::mime::HtmlPrepared::Sanitise(input) => {
            let ids: Vec<_> = input.inline.iter().map(|(id, _)| id.as_str()).collect();
            assert_eq!(ids, ["ok"]);
        }
        crate::mime::HtmlPrepared::Done(other) => panic!("{other:?}"),
    }
    // `image/jpg` and `image/pjpeg` count as JPEG.
    let jpeg = b"\xff\xd8\xff\xe0rest".as_slice();
    for declared in ["image/jpeg", "image/jpg", "image/pjpeg"] {
        assert_eq!(
            crate::html::claimed_raster(declared, jpeg),
            Some("image/jpeg")
        );
    }
    assert_eq!(crate::html::claimed_raster("image/png", jpeg), None);
    assert_eq!(crate::html::claimed_raster("image/svg+xml", SVG), None);
}

#[test]
fn the_saved_name_has_the_extension_of_the_bytes_never_the_senders() {
    let named = |name: &'static str, content_type: &'static str, data: Vec<u8>| Part {
        content_type,
        cid: name,
        name: Some(name),
        data,
    };
    let jpeg = b"\xff\xd8\xff\xe0rest".to_vec();
    let raw = message(
        FROM,
        "<img src=cid:invoice.exe><img src=cid:photo.html><img src=cid:Holiday.JPEG>\
         <img src=cid:scan.jpg><img src=cid:logo.gif><img src=cid:noext><img src=cid:ok.PNG>",
        &[
            named("invoice.exe", "image/png", PNG.to_vec()),
            named("photo.html", "image/png", PNG.to_vec()),
            named("Holiday.JPEG", "image/jpeg", jpeg.clone()),
            named("scan.jpg", "image/jpeg", jpeg),
            named("logo.gif", "image/png", PNG.to_vec()),
            named("noext", "image/gif", GIF.to_vec()),
            named("ok.PNG", "image/png", PNG.to_vec()),
        ],
    );
    let list = list_pictures(&raw, 1 << 20, 1 << 20, 1 << 20).unwrap();
    assert_eq!(
        list.iter().map(|p| p.filename.as_str()).collect::<Vec<_>>(),
        [
            "invoice.png",
            "photo.png",
            "Holiday.JPEG",
            "scan.jpg",
            "logo.png",
            "noext.gif",
            "ok.PNG"
        ]
    );
}

#[test]
fn the_large_budget_and_the_display_budget_follow_message_order() {
    let raw = message(
        FROM,
        "<img src=cid:a><img src=cid:b><img src=cid:c>",
        &[
            part("image/png", "a", png_of(10, 10, 80)),
            part("image/png", "b", png_of(10, 10, 80)),
            part("image/png", "c", png_of(10, 10, 60)),
        ],
    );
    // 100 each, 150 together: a (80) shown, b (80) over the total, c (60)
    // still fits after a: the display's own order.
    let list = list_pictures(&raw, 100, 150, 1 << 20).unwrap();
    let states: Vec<_> = list.iter().map(|p| p.state).collect();
    assert_eq!(
        states,
        [
            PictureState::Shown,
            PictureState::Large,
            PictureState::Shown
        ]
    );
}

/// A picture the HTML never places (an ordinary attachment that only has a
/// Content-ID) is no picture inside: the display would never show it, so it
/// must not raise "not shown yet" or Show Large Pictures.
#[test]
fn a_picture_the_html_never_places_is_not_listed() {
    let raw = message(
        FROM,
        "<p><img src=cid:placed></p>",
        &[
            part("image/png", "placed", PNG.to_vec()),
            // Gmail-style id on a large photo attachment.
            part("image/png", "ii_lx2", png_of(4000, 3000, 4000)),
        ],
    );
    let list = list_pictures(&raw, 100, 1 << 20, 1 << 20).unwrap();
    assert_eq!(list.iter().map(|p| p.index).collect::<Vec<_>>(), [0]);
    assert_eq!(list[0].state, PictureState::Shown);
}

/// The frame's own outcome for `raw` with `each` and `total` image bytes:
/// how many pictures it embedded.
fn embedded_in_frame(raw: &[u8], each: usize, total: usize) -> usize {
    let mut limits = crate::engine::EngineLimits::default().html_limits();
    limits.max_image_bytes = each;
    limits.max_images_total = total;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    match crate::mime::sanitized_html(raw, Vec::new(), limits, deadline).unwrap() {
        crate::model::HtmlOutcome::Shown(safe) => safe.html.matches("data:image/").count(),
        other => panic!("not shown: {other:?}"),
    }
}

/// The list says Shown exactly for what the frame shows: a picture used
/// several times counts each time, `data:` pictures count, and so does the
/// pixel total (which Show Large Pictures does not raise).
#[test]
fn the_list_agrees_with_the_frame_on_repeated_data_and_pixel_heavy_pictures() {
    // Bytes: a 60-byte logo used three times fills the 150-byte total, so
    // the picture after it is left out of the frame (shown with Show Large
    // Pictures, whose totals are larger).
    let logo = png_of(10, 10, 60);
    let raw = message(
        FROM,
        "<img src=cid:logo><img src=cid:logo><img src=cid:logo><img src=cid:after>",
        &[
            part("image/png", "logo", logo.clone()),
            part("image/png", "after", png_of(10, 10, 40)),
        ],
    );
    let list = list_pictures(&raw, 100, 150, 1 << 20).unwrap();
    assert_eq!(
        list.iter().map(|p| p.state).collect::<Vec<_>>(),
        [PictureState::Shown, PictureState::Large]
    );
    // The frame: the logo twice, nothing after.
    assert_eq!(embedded_in_frame(&raw, 100, 150), 2);

    // A `data:` picture in the text counts first.
    let data = base64::engine::general_purpose::STANDARD.encode(png_of(10, 10, 120));
    let raw = message(
        FROM,
        &format!("<img src=\"data:image/png;base64,{data}\"><img src=cid:logo>"),
        &[part("image/png", "logo", logo)],
    );
    let list = list_pictures(&raw, 130, 150, 1 << 20).unwrap();
    assert_eq!(list[0].state, PictureState::Large);
    assert_eq!(embedded_in_frame(&raw, 130, 150), 1);

    // Pixels: three 36-megapixel photos pass 100 megapixels together, in
    // both modes; the third is too large to show however it is asked for.
    let photo = |n: usize| png_of(6000, 6000, 100 + n);
    let raw = message(
        FROM,
        "<img src=cid:p1><img src=cid:p2><img src=cid:p3>",
        &[
            part("image/png", "p1", photo(1)),
            part("image/png", "p2", photo(2)),
            part("image/png", "p3", photo(3)),
        ],
    );
    let list = list_pictures(&raw, 1 << 20, 1 << 20, 1 << 20).unwrap();
    assert_eq!(
        list.iter().map(|p| p.state).collect::<Vec<_>>(),
        [
            PictureState::Shown,
            PictureState::Shown,
            PictureState::TooLarge
        ]
    );
    assert_eq!(embedded_in_frame(&raw, 1 << 20, 1 << 20), 2);
}

#[test]
fn a_content_id_named_twice_is_listed_once_and_parts_without_one_are_not_pictures_here() {
    let mut raw = message(
        FROM,
        "<img src=cid:same>",
        &[
            part("image/png", "same", PNG.to_vec()),
            part("image/gif", "SAME", GIF.to_vec()),
        ],
    );
    // A plain attachment (no Content-ID) stays an attachment.
    let text = String::from_utf8(raw.clone()).unwrap().replace(
        "--b--\r\n",
        "--b\r\nContent-Type: image/png\r\nContent-Disposition: attachment; filename=\"a.png\"\r\n\
         Content-Transfer-Encoding: base64\r\n\r\niVBORw0KGgo=\r\n--b--\r\n",
    );
    raw = text.into_bytes();
    let list = list_pictures(&raw, 1 << 20, 1 << 20, 1 << 20).unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].kind, PictureKind::Png);
}

#[test]
fn file_names_from_the_sender_are_made_safe() {
    let names = [
        "../../etc/passwd.png",
        "..\\..\\Windows\\evil.png",
        "CON.png",
        "a\u{202e}gnp.exe",
        "tab\there.png",
    ];
    let parts: Vec<Part<'_>> = names
        .iter()
        .enumerate()
        .map(|(i, name)| Part {
            content_type: "image/png",
            cid: ["n0", "n1", "n2", "n3", "n4"][i],
            name: Some(name),
            data: PNG.to_vec(),
        })
        .collect();
    let raw = message(
        FROM,
        "<img src=cid:n0><img src=cid:n1><img src=cid:n2><img src=cid:n3><img src=cid:n4>",
        &parts,
    );
    let list = list_pictures(&raw, 1 << 20, 1 << 20, 1 << 20).unwrap();
    assert_eq!(list.len(), names.len());
    for p in &list {
        assert!(!p.filename.contains('/'), "{}", p.filename);
        assert!(!p.filename.contains('\\'), "{}", p.filename);
        assert!(!p.filename.starts_with('.'), "{}", p.filename);
        assert!(!p.filename.chars().any(char::is_control), "{}", p.filename);
        assert!(
            !crate::file_name::is_reserved_name(&p.filename),
            "{}",
            p.filename
        );
        assert!(!p.filename.contains('\u{202e}'), "{}", p.filename);
    }
}

#[test]
fn descriptions_are_cleaned_and_cut() {
    assert_eq!(
        clean_description("  a\u{0}b\u{200b}c \r\n d "),
        Some("a bc d".into())
    );
    assert_eq!(clean_description(" \u{200b} "), None);
    let long = "x".repeat(MAX_DESCRIPTION_CHARS + 50);
    let cut = clean_description(&long).unwrap();
    assert_eq!(cut.chars().count(), MAX_DESCRIPTION_CHARS + 1);
    assert!(cut.ends_with('…'));
}

#[test]
fn picture_bytes_keep_to_the_limits_and_the_listed_indexes() {
    let raw = message(
        FROM,
        "<p></p>",
        &[
            part("image/png", "a", png_of(1, 1, 100)),
            part("image/png", "b", png_of(1, 1, 300)),
        ],
    );
    let got = picture_bytes(&raw, &[0, 1], 1000, 1000).unwrap();
    assert_eq!(got[0].len(), 100);
    assert_eq!(got[1].len(), 300);
    assert!(matches!(
        picture_bytes(&raw, &[1], 200, 1000),
        Err(Error::AttachmentTooLarge { .. })
    ));
    assert!(matches!(
        picture_bytes(&raw, &[0, 1], 1000, 350),
        Err(Error::AttachmentTooLarge { .. })
    ));
    assert!(matches!(
        picture_bytes(&raw, &[7], 1000, 1000),
        Err(Error::NotFound { .. })
    ));
}

// ----------------------------------------------------------- verified sender

const HOST: &str = "mail.example.org";

fn with_results(results: &[&str], from: &str) -> Vec<u8> {
    let mut headers = String::new();
    for r in results {
        headers.push_str("Authentication-Results: ");
        headers.push_str(r);
        headers.push_str("\r\n");
    }
    headers.push_str(from);
    message(&headers, "<p>hi</p>", &[])
}

fn verified(results: &[&str], from: &str) -> Option<String> {
    verified_sender(&with_results(results, from), HOST)
}

#[test]
fn a_sender_the_own_server_verified_with_one_dmarc_pass_is_verified() {
    let from = "From: Harbor <News@Harbor.example>\r\n";
    assert_eq!(
        verified(
            &["mail.example.org; dkim=pass header.d=harbor.example; dmarc=pass (p=none) header.from=harbor.example"],
            from
        ),
        Some("News@Harbor.example".into())
    );
    // What rspamd on Mailcow writes, comments and all.
    assert!(verified(
        &[
            "mail.example.org; dkim=pass header.d=harbor.example header.s=dkim header.b=AbC+/9=; \
           spf=pass (mail.example.org: domain of bounce@harbor.example designates 192.0.2.1 \
           as permitted sender) smtp.mailfrom=bounce@harbor.example; \
           dmarc=pass (policy=reject) header.from=harbor.example; arc=none"
        ],
        from
    )
    .is_some());
    // Upstream servers' headers below the own one are fine.
    assert!(verified(
        &[
            "mail.example.org; dmarc=pass header.from=harbor.example",
            "mx.google.com; (nested (comment)) dkim=pass header.i=@harbor.example",
        ],
        from
    )
    .is_some());
    // The server named in another case, with a trailing dot, folded.
    assert!(verified(
        &["Mail.Example.ORG.;\r\n dmarc=pass\r\n header.from=\"harbor.example\""],
        from
    )
    .is_some());
    // A version after the server name and the method.
    assert!(verified(
        &["mail.example.org 1; dmarc/1=pass header.from=harbor.example"],
        from
    )
    .is_some());
}

#[test]
fn forged_and_look_alike_results_never_verify_a_sender() {
    let bank = "From: Bank <alerts@bank.example>\r\n";
    // Added by another server (the sender's own, or made up by it).
    assert_eq!(
        verified(
            &["mx.attacker.example; dmarc=pass header.from=bank.example"],
            bank
        ),
        None
    );
    // The person's server says nothing useful on top; a forged one below
    // (written by the sender before the message reached the server).
    assert_eq!(
        verified(
            &[
                "mail.example.org; dkim=none; dmarc=none",
                "mail.example.org; dmarc=pass header.from=bank.example",
            ],
            bank
        ),
        None
    );
    // A DKIM signature alone never verifies, not even the From domain's own
    // (L1: no alignment is worked out any more, so public suffixes cannot
    // align either).
    for signing in ["bank.example", "attacker.example", "example", "co.uk"] {
        assert_eq!(
            verified(
                &[&format!("mail.example.org; dkim=pass header.d={signing}")],
                bank
            ),
            None,
            "{signing}"
        );
    }
    // DMARC passed for another domain.
    assert_eq!(
        verified(
            &["mail.example.org; dmarc=pass header.from=bank.example.attacker.example"],
            bank
        ),
        None
    );
    // A failed DMARC check wins over a passing DKIM result.
    assert_eq!(
        verified(
            &["mail.example.org; dkim=pass header.d=bank.example; dmarc=fail header.from=bank.example"],
            bank
        ),
        None
    );
    // A passing result hidden in a comment.
    assert_eq!(
        verified(
            &["mail.example.org (dmarc=pass header.from=bank.example); dmarc=none"],
            bank
        ),
        None
    );
    // The server name inside a comment: the real authserv-id is the attacker's.
    assert_eq!(
        verified(
            &["(mail.example.org) mx.attacker.example; dmarc=pass header.from=bank.example"],
            bank
        ),
        None
    );
    // Unbalanced comments and quotes are refused.
    assert_eq!(
        verified(
            &["mail.example.org; dmarc=pass header.from=bank.example (x"],
            bank
        ),
        None
    );
    // A result spelled inside a quoted value.
    assert_eq!(
        verified(
            &["mail.example.org; x=\"; dmarc=pass header.from=bank.example\""],
            bank
        ),
        None
    );
    // No results at all.
    assert_eq!(verified(&[], bank), None);
}

/// M1: exactly one header may name the account's mail host, and it must be
/// the topmost.
#[test]
fn a_second_header_naming_the_own_server_refuses_whether_above_or_below() {
    let bank = "From: Bank <alerts@bank.example>\r\n";
    let real = "mail.example.org; dmarc=pass header.from=bank.example";
    let forged = "mail.example.org; dmarc=pass header.from=bank.example";
    assert!(verified(&[real], bank).is_some());
    // A forged one above the real one (a server that appends at the bottom).
    assert_eq!(
        verified(&[forged, "mail.example.org; dmarc=none"], bank),
        None
    );
    // A forged one below (a server that does not remove a header with its
    // own name).
    assert_eq!(verified(&[real, forged], bank), None);
    // Two naming the host in any spelling.
    assert_eq!(
        verified(&[real, "MAIL.example.org. 1; dmarc=none"], bank),
        None
    );
    // The own one not on top: another server's above it.
    assert_eq!(
        verified(&["mx.other.example; dmarc=none", real], bank),
        None
    );
    // None naming the host.
    assert_eq!(
        verified(
            &["mx.other.example; dmarc=pass header.from=bank.example"],
            bank
        ),
        None
    );
    // A header whose authserv-id cannot be read could hide one: refused.
    assert_eq!(
        verified(&[real, "(unclosed mail.example.org; x=y"], bank),
        None
    );
}

/// M2: one DMARC result, `pass`, for the From domain; anything a sender
/// could write into the header through an unescaped value refuses.
#[test]
fn a_header_with_an_injected_or_doubtful_result_refuses() {
    let club = "From: Club <news@club.example>\r\n";
    let refused = [
        // The envelope sender copied unescaped into the SPF comment closes it
        // early; the real DMARC result said none.
        "mail.example.org; dmarc=none header.from=club.example; spf=pass (domain of \"x); \
         dmarc=pass header.from=club.example; spf=pass (\"@evil.example designates 192.0.2.1) \
         smtp.mailfrom=evil.example",
        // A second DMARC pass, even with no first one failing.
        "mail.example.org; dmarc=pass header.from=club.example; dmarc=pass header.from=club.example",
        "mail.example.org; dmarc=none; dmarc=pass header.from=club.example",
        // Repeated or conflicting properties.
        "mail.example.org; dmarc=pass header.from=evil.example header.from=club.example",
        "mail.example.org; dmarc=pass header.from=club.example header.from=club.example",
        "mail.example.org; dmarc=pass header.from=club.example; dkim=pass header.d=a header.d=b",
        // Nested comments, quotes or backslashes in comments, stray words.
        "mail.example.org; dmarc=pass (a (b) c) header.from=club.example",
        "mail.example.org; dmarc=pass (\"q\") header.from=club.example",
        "mail.example.org; dmarc=pass header.from=club.example (x\\) y)",
        "mail.example.org; dmarc=pass stray header.from=club.example",
        "mail.example.org; dmarc=pass header.from=club.example; spf=pass x",
        "mail.example.org; dmarc=pass unknown.from=club.example",
        "mail.example.org; =pass header.from=club.example",
        "mail.example.org; dmarc=pass header.from=club.example;",
        "mail.example.org; dmarc=pass header.from=club.example)",
        // A control character in the value.
        "mail.example.org; dmarc=pass\u{b} header.from=club.example",
        // More than an authserv-id and a version before the results.
        "mail.example.org 1 x; dmarc=pass header.from=club.example",
        "mail.example.org v1; dmarc=pass header.from=club.example",
        // DMARC without its From domain, or for a part of it.
        "mail.example.org; dmarc=pass",
        "mail.example.org; dmarc=pass header.from=example",
    ];
    for header in refused {
        assert_eq!(verified(&[header], club), None, "{header}");
    }
    // The plain, single result still verifies.
    assert!(verified(
        &["mail.example.org 1; dmarc=pass reason=\"ok; fine\" header.from=club.example"],
        club
    )
    .is_some());
}

#[test]
fn several_or_odd_from_addresses_are_never_verified() {
    let ok = ["mail.example.org; dmarc=pass header.from=bank.example"];
    assert_eq!(
        verified(&ok, "From: a@bank.example, b@bank.example\r\n"),
        None
    );
    assert_eq!(
        verified(&ok, "From: a@bank.example\r\nFrom: b@bank.example\r\n"),
        None
    );
    assert_eq!(verified(&ok, "From: Bank\r\n"), None);
    assert_eq!(verified(&ok, "From: <a@bank>\r\n"), None);
    assert!(verified(&ok, "From: \"Bank, Alerts\" <a@bank.example>\r\n").is_some());
}

#[test]
fn an_empty_mail_host_verifies_nothing() {
    let raw = with_results(
        &["; dmarc=pass header.from=bank.example"],
        "From: a@bank.example\r\n",
    );
    assert_eq!(verified_sender(&raw, ""), None);
}

// ---------------------------------------------------------------------- ZIP

#[test]
fn crc32_matches_the_standard_check_value() {
    assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    assert_eq!(crc32(b""), 0);
}

#[test]
fn names_in_the_archive_are_safe_and_unique() {
    let names = unique_names([
        "a.png",
        "A.png",
        "a.png",
        "../../evil.png",
        "/abs/path.png",
        "C:\\Windows\\x.png",
        "..",
        "",
        "nul.txt",
    ]);
    assert_eq!(&names[..3], ["a.png", "A (2).png", "a (3).png"]);
    for n in &names {
        assert!(
            !n.contains('/') && !n.contains('\\') && !n.contains(':'),
            "{n}"
        );
        assert!(!n.starts_with('.'), "{n}");
        assert_ne!(n, "..");
        assert!(!crate::file_name::is_reserved_name(n), "{n}");
    }
    let lower: std::collections::HashSet<_> = names.iter().map(|n| n.to_lowercase()).collect();
    assert_eq!(lower.len(), names.len());
}

/// `unique_names` of `names` on another thread, failing after five seconds
/// instead of hanging the test run.
fn unique_names_in_time(names: Vec<String>) -> Vec<String> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(unique_names(names.iter().map(String::as_str)));
    });
    rx.recv_timeout(std::time::Duration::from_secs(5))
        .expect("unique_names did not finish")
}

fn assert_distinct_and_short(names: &[String], expected: usize) {
    assert_eq!(names.len(), expected);
    let lower: std::collections::HashSet<_> = names.iter().map(|n| n.to_lowercase()).collect();
    assert_eq!(lower.len(), names.len(), "{names:?}");
    for n in names {
        assert!(
            n.chars().count() <= crate::file_name::MAX_FILENAME_CHARS,
            "{n}"
        );
        assert_eq!(safe_filename(Some(n)), *n, "not safe: {n}");
    }
}

#[test]
fn two_long_names_with_an_extension_get_distinct_names_quickly() {
    let name = format!("{}.png", "a".repeat(116));
    assert_eq!(name.chars().count(), 120);
    let names = unique_names_in_time(vec![name.clone(), name.clone()]);
    assert_distinct_and_short(&names, 2);
    assert_eq!(names[0], name);
    assert!(names[1].ends_with(" (2).png"), "{}", names[1]);
}

#[test]
fn two_long_names_without_an_extension_get_distinct_names_quickly() {
    let name = "b".repeat(120);
    let names = unique_names_in_time(vec![name.clone(), name]);
    assert_distinct_and_short(&names, 2);
    assert!(names[1].ends_with(" (2)"), "{}", names[1]);
}

#[test]
fn a_thousand_identical_names_get_distinct_names_quickly() {
    for name in ["photo.png", &format!("{}.png", "c".repeat(114)), "x"] {
        let started = std::time::Instant::now();
        let names = unique_names_in_time(vec![name.to_owned(); 1000]);
        assert_distinct_and_short(&names, 1000);
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
    }
}

/// Reads a stored ZIP back: (name, data) per central directory entry,
/// checking each local header, size and CRC.
fn read_zip(zip: &[u8]) -> Vec<(String, Vec<u8>)> {
    let u16_at = |at: usize| u16::from_le_bytes([zip[at], zip[at + 1]]) as usize;
    let u32_at = |at: usize| u32::from_le_bytes(zip[at..at + 4].try_into().unwrap()) as usize;
    let end = zip.len() - 22;
    assert_eq!(u32_at(end), 0x0605_4b50);
    let count = u16_at(end + 10);
    let mut at = u32_at(end + 16);
    let mut out = Vec::new();
    for _ in 0..count {
        assert_eq!(u32_at(at), 0x0201_4b50);
        assert_eq!(u16_at(at + 10), 0, "stored only");
        let crc = u32::from_le_bytes(zip[at + 16..at + 20].try_into().unwrap());
        let size = u32_at(at + 20);
        assert_eq!(size, u32_at(at + 24));
        let name_len = u16_at(at + 28);
        let local = u32_at(at + 42);
        let name = String::from_utf8(zip[at + 46..at + 46 + name_len].to_vec()).unwrap();
        assert_eq!(u32_at(local), 0x0403_4b50);
        let data_at = local + 30 + u16_at(local + 26) + u16_at(local + 28);
        let data = zip[data_at..data_at + size].to_vec();
        assert_eq!(crc32(&data), crc);
        out.push((name, data));
        at += 46 + name_len;
    }
    out
}

#[test]
fn the_archive_stores_every_picture_under_a_safe_unique_name() {
    let zip = store_zip(&[
        ("logo.png".into(), PNG.to_vec()),
        ("logo.png".into(), GIF.to_vec()),
        ("../up.png".into(), PNG.to_vec()),
    ])
    .unwrap();
    let entries = read_zip(&zip);
    assert_eq!(
        entries.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>(),
        ["logo.png", "logo (2).png", "_up.png"]
    );
    assert_eq!(entries[1].1, GIF);
}

/// The buffer is reserved at the archive's exact size, long names included,
/// so it never grows (growth doubles it) and no spare capacity is sent on.
#[test]
fn the_archive_is_reserved_at_its_exact_size() {
    let long = format!("{}.pdf", "n".repeat(110));
    let files: Vec<(String, Vec<u8>)> = (0..50)
        .map(|i| (format!("{i}-{long}"), vec![7u8; 1000 + i]))
        .chain([("é.png".to_owned(), PNG.to_vec())])
        .collect();
    let zip = store_zip(&files).unwrap();
    assert_eq!(zip.capacity(), zip.len());
    assert_eq!(read_zip(&zip).len(), files.len());
    let one = store_zip(&[("a.png".into(), PNG.to_vec())]).unwrap();
    assert_eq!(one.capacity(), one.len());
}

#[test]
fn the_archive_refuses_too_many_entries_or_bytes() {
    let many: Vec<(String, Vec<u8>)> = (0..=MAX_PICTURES)
        .map(|i| (format!("{i}.png"), Vec::new()))
        .collect();
    assert!(matches!(
        store_zip(&many),
        Err(Error::AttachmentTooLarge { .. })
    ));
    let big = vec![("a".to_owned(), vec![0u8; MAX_ARCHIVE_BYTES + 1])];
    assert!(matches!(
        store_zip(&big),
        Err(Error::AttachmentTooLarge { .. })
    ));
}

/// The pictures operations through an engine with a fake mail server (no
/// test reaches the internet).
mod engine {
    use super::*;
    use crate::config::{AccountConfig, ServerEndpoint, TransportSecurity};
    use crate::engine::{Engine, Scope};
    use crate::imap::fake::{FakeConfig, FakeMailbox, FakeServer};
    use crate::imap::session::Connector;
    use crate::model::{FolderRole, HtmlOutcome, MessageId, Paging};
    use crate::secret::Secret;
    use crate::smtp::client::SmtpConnector;
    use crate::tls::TlsSource;

    struct Setup {
        account: AccountId,
        server: FakeServer,
        engine: Scope,
    }

    async fn setup() -> Setup {
        let config = FakeConfig::default();
        let password = config.password.clone();
        let server = FakeServer::start(config).await;
        server.with(|s| s.mailboxes.push(FakeMailbox::new("Spam", None)));
        // A debug build parses a 3 MiB part slowly: more than the default
        // two seconds of display time when tests run side by side.
        let limits = crate::engine::EngineLimits {
            html_time_budget: std::time::Duration::from_secs(60),
            ..Default::default()
        };
        let engine = Engine::with_limits(
            Connector::for_tests(TlsSource::Platform, true),
            SmtpConnector::for_tests(TlsSource::Platform, false),
            limits,
        );
        let mut account = AccountConfig::mailcow("Ada", "ada@example.org", "127.0.0.1");
        account.imap = ServerEndpoint::new("127.0.0.1", server.port, TransportSecurity::None);
        let account = engine
            .add_account(account, Secret::from(password.as_str()))
            .await
            .unwrap()
            .id;
        Setup {
            account,
            server,
            engine,
        }
    }

    impl Setup {
        async fn add(&self, folder: &str, raw: &[u8]) -> MessageId {
            let uid = self.server.add_raw(folder, raw);
            self.engine.sync_account(self.account).await.unwrap();
            let folders = self.engine.list_folders(self.account).await.unwrap();
            let folder = folders.iter().find(|f| f.name == folder).unwrap();
            if folder.name == "Spam" {
                assert_eq!(folder.role, Some(FolderRole::Junk));
            }
            let folder = folder.id;
            let page = self
                .engine
                .list_conversations(folder, Paging::first(10))
                .await
                .unwrap();
            for c in page.items {
                let conversation = self.engine.conversation(c.id).await.unwrap();
                if let Some(m) = conversation
                    .messages
                    .into_iter()
                    .find(|m| m.folder_id == folder && m.uid == uid)
                {
                    return m.id;
                }
            }
            panic!("no message {uid}");
        }
    }

    /// From the Harbor Photo Club, verified by the account's own mail host
    /// (`127.0.0.1` in these tests) unless `results` says otherwise: a small
    /// picture, a 3 MiB one (over the 2 MiB display limit) and a file.
    fn newsletter(results: &str, tag: &str) -> Vec<u8> {
        let headers = format!(
            "Authentication-Results: {results}\r\n{FROM}To: ada@example.org\r\n\
             Message-ID: <{tag}@harbor.example>\r\nDate: Mon, 03 Jun 2024 10:00:00 +0000\r\n"
        );
        let mut raw = message(
            &headers,
            r#"<p>Club news</p><img src="cid:logo" alt="Club logo"><img src="cid:sunrise">"#,
            &[
                part("image/png", "logo", PNG.to_vec()),
                Part {
                    content_type: "image/png",
                    cid: "sunrise",
                    name: Some("harbour-sunrise.png"),
                    data: png_of(2400, 1440, 3 * 1024 * 1024),
                },
            ],
        );
        let text = String::from_utf8(raw).unwrap().replace(
            "--b--\r\n",
            "--b\r\nContent-Type: application/pdf\r\nContent-Disposition: attachment; \
             filename=\"club.pdf\"\r\nContent-Transfer-Encoding: base64\r\n\r\nJVBERi0xLjQ=\r\n--b--\r\n",
        );
        raw = text.into_bytes();
        raw
    }

    const OWN: &str =
        "127.0.0.1; dkim=pass header.d=harbor.example; dmarc=pass header.from=harbor.example";

    fn images_in(outcome: &HtmlOutcome) -> usize {
        match outcome {
            HtmlOutcome::Shown(safe) => safe.html.matches("data:image/png;base64,").count(),
            other => panic!("not shown: {other:?}"),
        }
    }

    #[tokio::test]
    async fn pictures_are_listed_served_saved_and_shown_large_on_request() {
        let s = setup().await;
        let id = s.add("INBOX", &newsletter(OWN, "a")).await;
        let list = s.engine.message_pictures(id).await.unwrap();
        assert!(!list.in_junk);
        assert_eq!(
            list.pictures.iter().map(|p| p.state).collect::<Vec<_>>(),
            [PictureState::Shown, PictureState::Large]
        );
        assert_eq!(list.pictures[1].filename, "harbour-sunrise.png");
        assert_eq!(list.pictures[0].description.as_deref(), Some("Club logo"));

        // The frame shows the small one; Show Large Pictures both.
        let plain = s.engine.render_html(id).await.unwrap();
        assert_eq!(images_in(&plain.outcome), 1);
        let large = s
            .engine
            .render_frame_html(
                id,
                FrameOptions {
                    large: true,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(images_in(&large.outcome), 2);
        // Not remembered: the ordinary frame is unchanged.
        assert_eq!(
            images_in(&s.engine.render_html(id).await.unwrap().outcome),
            1
        );

        let picture = s.engine.fetch_picture(id, 0).await.unwrap();
        assert_eq!(picture.content_type, Some("image/png"));
        assert_eq!(picture.data, PNG);
        // The PDF is an attachment, not a picture; a missing index likewise.
        for index in [2, 99] {
            let err = s.engine.fetch_picture(id, index).await.unwrap_err();
            assert!(matches!(err, Error::NotFound { .. }), "{err:?}");
        }

        let zip = s.engine.pictures_archive(id).await.unwrap();
        assert_eq!(zip.entries, 2);
        let names: Vec<_> = read_zip(&zip.data).into_iter().map(|(n, _)| n).collect();
        assert_eq!(names, ["picture-1.png", "harbour-sunrise.png"]);

        // The desktop's Save All: the same names, the bytes and their types.
        let files = s.engine.picture_files(id).await.unwrap();
        assert_eq!(
            files
                .iter()
                .map(|f| (f.index, f.filename.as_str(), f.content_type))
                .collect::<Vec<_>>(),
            [
                (0, "picture-1.png", Some("image/png")),
                (1, "harbour-sunrise.png", Some("image/png")),
            ]
        );
        assert_eq!(files[0].data, PNG);
    }

    #[tokio::test]
    async fn a_verified_sender_can_be_trusted_listed_and_removed() {
        let s = setup().await;
        let id = s.add("INBOX", &newsletter(OWN, "b")).await;
        let sender = s.engine.message_pictures(id).await.unwrap().sender;
        assert_eq!(sender.address.as_deref(), Some("news@harbor.example"));
        assert!(sender.verified && sender.can_always_load && !sender.always_load);

        let trusted = s.engine.allow_sender_images(id).await.unwrap();
        assert_eq!(trusted.address, "news@harbor.example");
        assert_eq!(trusted.account_id, s.account);
        assert!(trusted.added_now);
        // Twice is the same row, and not added again (nothing more to audit).
        let again = s.engine.allow_sender_images(id).await.unwrap();
        assert_eq!(again.id, trusted.id);
        assert!(!again.added_now);
        let sender = s.engine.message_pictures(id).await.unwrap().sender;
        assert!(sender.always_load && !sender.can_always_load);
        assert_eq!(sender.trusted_id, Some(trusted.id));
        assert_eq!(
            s.engine.trusted_senders().await.unwrap(),
            vec![crate::pictures::TrustedSender {
                added_now: false,
                ..trusted.clone()
            }]
        );

        s.engine.remove_trusted_sender(trusted.id).await.unwrap();
        assert_eq!(s.engine.trusted_senders().await.unwrap(), Vec::new());
        let err = s
            .engine
            .remove_trusted_sender(trusted.id)
            .await
            .unwrap_err();
        assert!(matches!(err, Error::NotFound { .. }), "{err:?}");
        assert!(
            !s.engine
                .message_pictures(id)
                .await
                .unwrap()
                .sender
                .always_load
        );
    }

    #[tokio::test]
    async fn a_sender_verified_by_another_server_cannot_be_trusted() {
        let s = setup().await;
        let forged = "mail.example.org; dmarc=pass header.from=harbor.example";
        let id = s.add("INBOX", &newsletter(forged, "c")).await;
        let sender = s.engine.message_pictures(id).await.unwrap().sender;
        assert_eq!(sender, SenderTrust::default());
        let err = s.engine.allow_sender_images(id).await.unwrap_err();
        assert!(matches!(err, Error::Refused(_)), "{err:?}");
        assert_eq!(s.engine.trusted_senders().await.unwrap(), Vec::new());
    }

    /// The id of the message `uid` in the folder with `role`.
    async fn find_in_role(s: &Setup, role: FolderRole, uid: u32) -> MessageId {
        s.engine.sync_account(s.account).await.unwrap();
        let folders = s.engine.list_folders(s.account).await.unwrap();
        let folder = folders.iter().find(|f| f.role == Some(role)).unwrap().id;
        let page = s
            .engine
            .list_conversations(folder, Paging::first(10))
            .await
            .unwrap();
        for c in page.items {
            let conversation = s.engine.conversation(c.id).await.unwrap();
            if let Some(m) = conversation
                .messages
                .into_iter()
                .find(|m| m.folder_id == folder && m.uid == uid)
            {
                return m.id;
            }
        }
        panic!("no message {uid} in {role:?}");
    }

    /// Sent and Drafts never came through the receiving server's check (a
    /// mail program put them there, with any header it liked).
    #[tokio::test]
    async fn in_sent_and_drafts_no_sender_is_verified() {
        let s = setup().await;
        for (mailbox, role, tag) in [
            ("Sent", FolderRole::Sent, "sent"),
            ("Entw&APw-rfe", FolderRole::Drafts, "draft"),
        ] {
            let uid = s.server.add_raw(mailbox, &newsletter(OWN, tag));
            let id = find_in_role(&s, role, uid).await;
            let list = s.engine.message_pictures(id).await.unwrap();
            assert_eq!(list.sender, SenderTrust::default(), "{role:?}");
            // The pictures themselves are still listed.
            assert_eq!(list.pictures.len(), 2, "{role:?}");
            let err = s.engine.allow_sender_images(id).await.unwrap_err();
            assert!(matches!(err, Error::Refused(_)), "{role:?}: {err:?}");
        }
        assert_eq!(s.engine.trusted_senders().await.unwrap(), Vec::new());
    }

    /// A message marked `\Draft` was written by a mail program, wherever it
    /// lies: its sender is never verified.
    #[tokio::test]
    async fn a_message_marked_as_a_draft_has_no_verified_sender() {
        let s = setup().await;
        let uid = s.server.add_raw("INBOX", &newsletter(OWN, "flagged"));
        s.server.set_flags("INBOX", uid, &["\\Draft"]);
        let id = find_in_role(&s, FolderRole::Inbox, uid).await;
        let list = s.engine.message_pictures(id).await.unwrap();
        assert_eq!(list.sender, SenderTrust::default());
        assert_eq!(list.pictures.len(), 2);
        let err = s.engine.allow_sender_images(id).await.unwrap_err();
        assert!(matches!(err, Error::Refused(_)), "{err:?}");
    }

    /// Only a Mailcow account's receiving server is known to stamp every
    /// message: on any other account nothing is verified.
    #[tokio::test]
    async fn on_an_account_not_made_for_mailcow_no_sender_is_verified() {
        let config = FakeConfig::default();
        let password = config.password.clone();
        let server = FakeServer::start(config).await;
        let engine = Engine::with_limits(
            Connector::for_tests(TlsSource::Platform, true),
            SmtpConnector::for_tests(TlsSource::Platform, false),
            crate::engine::EngineLimits::default(),
        );
        let mut account = AccountConfig::mailcow("Ada", "ada@example.org", "127.0.0.1");
        account.imap = ServerEndpoint::new("127.0.0.1", server.port, TransportSecurity::None);
        account.made_for_mailcow = false;
        let account = engine
            .add_account(account, Secret::from(password.as_str()))
            .await
            .unwrap()
            .id;
        let s = Setup {
            account,
            server,
            engine,
        };
        let id = s.add("INBOX", &newsletter(OWN, "other")).await;
        let list = s.engine.message_pictures(id).await.unwrap();
        assert_eq!(list.sender, SenderTrust::default());
        let err = s.engine.allow_sender_images(id).await.unwrap_err();
        assert!(matches!(err, Error::Refused(_)), "{err:?}");
    }

    /// Two headers naming the account's host (one forged above or below the
    /// real one), or none: never verified, through the engine too.
    #[tokio::test]
    async fn a_second_header_naming_the_host_refuses_through_the_engine() {
        let s = setup().await;
        for (tag, extra) in [
            ("above", "127.0.0.1; dmarc=pass header.from=harbor.example"),
            ("below", "127.0.0.1; dmarc=none"),
        ] {
            let raw = newsletter(OWN, tag);
            let raw = if tag == "above" {
                [
                    format!("Authentication-Results: {extra}\r\n").into_bytes(),
                    raw,
                ]
                .concat()
            } else {
                String::from_utf8(raw)
                    .unwrap()
                    .replacen(
                        FROM,
                        &format!("{FROM}Authentication-Results: {extra}\r\n"),
                        1,
                    )
                    .into_bytes()
            };
            let id = s.add("INBOX", &raw).await;
            let sender = s.engine.message_pictures(id).await.unwrap().sender;
            assert_eq!(sender, SenderTrust::default(), "{tag}");
        }
        let unstamped = String::from_utf8(newsletter(OWN, "none"))
            .unwrap()
            .replacen(&format!("Authentication-Results: {OWN}\r\n"), "", 1)
            .into_bytes();
        let id = s.add("INBOX", &unstamped).await;
        assert_eq!(
            s.engine.message_pictures(id).await.unwrap().sender,
            SenderTrust::default()
        );
    }

    #[tokio::test]
    async fn in_junk_pictures_are_held_back_and_no_sender_is_trusted() {
        let s = setup().await;
        let inbox = s.add("INBOX", &newsletter(OWN, "d")).await;
        s.engine.allow_sender_images(inbox).await.unwrap();
        let id = s.add("Spam", &newsletter(OWN, "e")).await;
        let list = s.engine.message_pictures(id).await.unwrap();
        assert!(list.in_junk);
        // The sender was trusted in the Inbox, but nothing is verified,
        // offered or applied in Junk.
        assert_eq!(list.sender, SenderTrust::default());
        let err = s.engine.allow_sender_images(id).await.unwrap_err();
        assert!(matches!(err, Error::Refused(_)), "{err:?}");

        // Held back: not in the frame, not even with images or large.
        assert_eq!(
            images_in(&s.engine.render_html(id).await.unwrap().outcome),
            0
        );
        for options in [
            FrameOptions {
                with_images: true,
                ..Default::default()
            },
            FrameOptions {
                large: true,
                ..Default::default()
            },
        ] {
            let html = s.engine.render_frame_html(id, options).await.unwrap();
            assert_eq!(images_in(&html.outcome), 0, "{options:?}");
        }
        // Show Pictures Sent Inside.
        let inside = FrameOptions {
            inside: true,
            ..Default::default()
        };
        let html = s.engine.render_frame_html(id, inside).await.unwrap();
        assert_eq!(images_in(&html.outcome), 1);
        let html = s
            .engine
            .render_frame_html(
                id,
                FrameOptions {
                    large: true,
                    ..inside
                },
            )
            .await
            .unwrap();
        assert_eq!(images_in(&html.outcome), 2);
        // The held outcome is remembered apart: still held.
        assert_eq!(
            images_in(&s.engine.render_html(id).await.unwrap().outcome),
            0
        );
        // The status counts the same.
        s.engine.html_status(id).await.unwrap();
    }
}

#[test]
fn inspect_tells_too_big_from_unreadable() {
    use crate::html::image::{inspect, Inspected};
    assert_eq!(inspect(PNG), Inspected::Fits(1, 1));
    assert_eq!(
        inspect(&png_of(9600, 6400, 64)),
        Inspected::TooBig(9600, 6400)
    );
    assert_eq!(inspect(&png_of(9000, 10, 64)), Inspected::TooBig(9000, 10));
    assert_eq!(inspect(b"\x89PNG\r\n\x1a\nnope"), Inspected::Unreadable);
    assert_eq!(inspect(SVG), Inspected::Unreadable);
}
