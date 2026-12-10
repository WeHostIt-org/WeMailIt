//! The shared checks of signatures and templates: the cleaning (D12), the
//! pictures (D5) and the limits (D13, D23).

use std::collections::HashSet;

use super::*;

const CID: &str = "0123456789abcdef0123456789abcdef@wemailit";

fn chunk(kind: &[u8], data: &[u8]) -> Vec<u8> {
    let mut out = u32::try_from(data.len()).unwrap().to_be_bytes().to_vec();
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    out.extend_from_slice(&[1, 2, 3, 4]);
    out
}

pub(crate) fn png(w: u32, h: u32) -> Vec<u8> {
    let mut ihdr = w.to_be_bytes().to_vec();
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    out.extend(chunk(b"IHDR", &ihdr));
    out.extend(chunk(b"tEXt", b"GPS\x00somewhere"));
    out.extend(chunk(b"IDAT", b"pixels"));
    out.extend(chunk(b"IEND", b""));
    out
}

fn ids(list: &[&str]) -> HashSet<String> {
    list.iter().map(|s| (*s).to_owned()).collect()
}

#[test]
fn the_composers_own_html_passes_unchanged() {
    let html = format!(
        "<p>Dana Reyes<br><b>Office</b> <i>Manager</i> <u>Ltd</u></p><ul><li>One</li></ul>\
         <ol><li>Two</li></ol><blockquote><p>Quote</p></blockquote>\
         <p><a href=\"https://example.com/\">example.com</a></p>\
         <div><img src=\"cid:{CID}\" alt=\"Logo\" width=\"120\" class=\"pic--small\" \
         style=\"max-width:100%;height:auto\"></div>"
    );
    let (out, cleaned) = clean_html(&html, &ids(&[CID]));
    assert_eq!(out, html);
    assert_eq!(cleaned, Cleaned::default());
}

#[test]
fn colours_fonts_tables_scripts_and_remote_pictures_are_removed_and_counted() {
    let html =
        "<table><tr><td style=\"color:red\"><font face=\"Comic\">Hi</font></td></tr></table>\
                <script>alert(1)</script><img src=\"https://tracker.example/p.gif\">\
                <img src=\"http://example.com/a.png\" alt=\"x\"><svg><circle/></svg>\
                <a href=\"javascript:alert(1)\" onclick=\"x()\">link</a>\
                <p class=\"MsoNormal\">Text</p><img src=\"data:image/png;base64,AAAA\">";
    let (out, cleaned) = clean_html(html, &HashSet::new());
    assert_eq!(cleaned.remote_pictures, 2);
    assert!(cleaned.other);
    for gone in [
        "table",
        "style",
        "font",
        "script",
        "alert",
        "svg",
        "img",
        "javascript",
        "onclick",
        "class",
        "tracker",
    ] {
        assert!(!out.contains(gone), "{gone} in {out}");
    }
    assert!(out.contains("Hi"));
    assert!(out.contains("<p>Text</p>"));
    assert!(out.contains("<a>link</a>"));
}

#[test]
fn a_picture_the_item_does_not_carry_is_left_out() {
    let html = format!("<p>A</p><div><img src=\"cid:{CID}\" alt=\"Logo\"></div>");
    let (out, cleaned) = clean_html(&html, &HashSet::new());
    assert_eq!(out, "<p>A</p><div></div>");
    assert!(cleaned.other);
    assert_eq!(cleaned.remote_pictures, 0);
}

#[test]
fn characters_are_counted_in_the_text_only() {
    assert_eq!(text_chars("<p>Dana &amp; Co</p><p><b>Hi</b></p>"), 11);
}

#[test]
fn a_signature_with_a_picture_is_checked_and_its_details_removed() {
    let data = png(40, 20);
    let checked = check_signature(SignatureInput {
        name: "  Work Full ".into(),
        format: SignatureFormat::Rich,
        body: format!("<p>Dana</p><div><img src=\"cid:{CID}\" alt=\"Logo\"></div>"),
        pictures: vec![PictureUpload {
            content_id: CID.into(),
            filename: "logo.png".into(),
            data: data.clone(),
        }],
    })
    .unwrap();
    assert_eq!(checked.name, "Work Full");
    assert_eq!(checked.pictures.len(), 1);
    assert_eq!(checked.pictures[0].content_type, "image/png");
    // The text chunk with the location is gone.
    assert!(checked.pictures[0].data.len() < data.len());
    assert!(!checked.pictures[0].data.windows(3).any(|w| w == b"GPS"));
}

#[test]
fn svg_and_a_fourth_picture_and_over_512_kb_are_refused() {
    let svg = check_signature(SignatureInput {
        name: "A".into(),
        format: SignatureFormat::Rich,
        body: format!("<div><img src=\"cid:{CID}\"></div>"),
        pictures: vec![PictureUpload {
            content_id: CID.into(),
            filename: "a.svg".into(),
            data: b"<svg xmlns=\"http://www.w3.org/2000/svg\"><script/></svg>".to_vec(),
        }],
    })
    .unwrap_err();
    assert_eq!(svg[0].field, "pictures[0]");
    assert_eq!(svg[0].code, "not_allowed");

    let four: Vec<PictureUpload> = (0..4)
        .map(|i| PictureUpload {
            content_id: format!("{i:032x}@wemailit"),
            filename: "p.png".into(),
            data: png(1, 1),
        })
        .collect();
    let err = check_signature(SignatureInput {
        name: "A".into(),
        format: SignatureFormat::Rich,
        body: String::new(),
        pictures: four,
    })
    .unwrap_err();
    assert_eq!(err[0].code, "too_many");

    let mut big = png(10, 10);
    let mut idat = vec![0u8; MAX_SIGNATURE_PICTURE_BYTES];
    idat[0] = 1;
    big.truncate(big.len() - 12);
    big.extend(chunk(b"IDAT", &idat));
    big.extend(chunk(b"IEND", b""));
    let err = check_signature(SignatureInput {
        name: "A".into(),
        format: SignatureFormat::Rich,
        body: format!("<div><img src=\"cid:{CID}\"></div>"),
        pictures: vec![PictureUpload {
            content_id: CID.into(),
            filename: "big.png".into(),
            data: big,
        }],
    })
    .unwrap_err();
    assert_eq!(err[0].field, "pictures");
    assert_eq!(err[0].code, "too_large");
}

#[test]
fn names_and_lengths_are_limited() {
    let err = check_signature(SignatureInput {
        name: "x".repeat(61),
        format: SignatureFormat::Plain,
        body: "y".repeat(10_001),
        pictures: Vec::new(),
    })
    .unwrap_err();
    let codes: Vec<(&str, &str)> = err.iter().map(|e| (e.field.as_str(), e.code)).collect();
    assert_eq!(codes, [("name", "too_long"), ("body", "too_long")]);
    let err = check_signature(SignatureInput {
        name: "  ".into(),
        format: SignatureFormat::Plain,
        body: String::new(),
        pictures: Vec::new(),
    })
    .unwrap_err();
    assert_eq!(err[0].code, "required");
    let ok = check_signature(SignatureInput {
        name: "Plain".into(),
        format: SignatureFormat::Plain,
        body: "Dana\r\nOffice\u{7}".into(),
        pictures: Vec::new(),
    })
    .unwrap();
    assert_eq!(ok.body, "Dana\nOffice");
}

#[test]
fn a_template_keeps_files_within_its_limits() {
    let input = |files: Vec<FileUpload>| TemplateInput {
        name: "Follow-Up".into(),
        account: None,
        subject: "Re: \n Next steps".into(),
        html: "<p>Hi [First Name],</p>".into(),
        kept_files: Vec::new(),
        files,
    };
    let file = |n: usize| FileUpload {
        filename: format!("f{n}.pdf"),
        content_type: "application/pdf; name=x".into(),
        content_id: None,
        data: vec![1; 10],
    };
    let ok = check_template(input((0..5).map(file).collect()), &KeptFiles::default()).unwrap();
    assert_eq!(ok.subject, "Re:   Next steps");
    assert_eq!(ok.html, "<p>Hi [First Name],</p>");
    assert_eq!(ok.files[0].content_type, "application/pdf");
    let err = check_template(input((0..6).map(file).collect()), &KeptFiles::default()).unwrap_err();
    assert_eq!(err[0].code, "too_many");
    // Kept files count too.
    let kept = KeptFiles {
        files: vec![(7, None, MAX_TEMPLATE_BYTES)],
    };
    let err = check_template(input(vec![file(1)]), &kept).unwrap_err();
    assert_eq!(err[0].code, "too_large");
}

#[test]
fn a_declared_type_is_only_ever_a_type() {
    assert_eq!(safe_content_type("application/pdf"), "application/pdf");
    assert_eq!(safe_content_type("Text/Plain; charset=x"), "text/plain");
    for active in [
        "text/html",
        "image/svg+xml",
        "application/xhtml+xml",
        "text/xml",
        "text/javascript",
        "application/ecmascript",
        "multipart/mixed",
        "message/rfc822",
    ] {
        assert_eq!(
            safe_content_type(active),
            "application/octet-stream",
            "{active}"
        );
    }
    assert_eq!(
        safe_content_type("text/html\r\nX: y"),
        "application/octet-stream"
    );
    assert_eq!(safe_content_type(""), "application/octet-stream");
}
