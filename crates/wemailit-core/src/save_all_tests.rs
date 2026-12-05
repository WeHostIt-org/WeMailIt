use super::*;
use crate::file_name::MAX_FILENAME_CHARS;
use crate::pictures::store_zip;

/// A message with `parts` (headers of the part, body) after a text part.
fn message(parts: &[(&str, &str)]) -> Vec<u8> {
    let mut m = String::from(
        "From: a@example.org\r\nTo: b@example.org\r\nSubject: Files\r\nMIME-Version: 1.0\r\n\
         Content-Type: multipart/mixed; boundary=\"b\"\r\n\r\n--b\r\n\
         Content-Type: text/plain\r\n\r\nHello\r\n",
    );
    for (headers, body) in parts {
        m.push_str("--b\r\n");
        m.push_str(headers);
        m.push_str("\r\n\r\n");
        m.push_str(body);
        m.push_str("\r\n");
    }
    m.push_str("--b--\r\n");
    m.into_bytes()
}

fn file(name: &str) -> String {
    format!("Content-Type: application/octet-stream\r\nContent-Disposition: attachment; filename=\"{name}\"")
}

fn names(files: &ArchiveFiles) -> Vec<&str> {
    files.files.iter().map(|(n, _)| n.as_str()).collect()
}

#[test]
fn only_pictures_shown_in_the_text_are_not_listed() {
    let a = |inline: bool, content_type: &str, cid: Option<&str>| Attachment {
        index: 0,
        filename: None,
        content_type: content_type.to_owned(),
        size: 1,
        inline,
        content_id: cid.map(str::to_owned),
    };
    assert!(listed(&a(false, "image/png", Some("x"))));
    assert!(listed(&a(false, "application/pdf", None)));
    // An inline photo without a Content-ID (phones send those) is a file.
    assert!(listed(&a(true, "image/jpeg", None)));
    assert!(listed(&a(true, "image/jpeg", Some(""))));
    // An inline PDF with a Content-ID (Apple Mail) is a file.
    assert!(listed(&a(true, "application/pdf", Some("x"))));
    assert!(!listed(&a(true, "image/png", Some("logo"))));
}

#[test]
fn files_come_in_order_with_safe_unique_names() {
    let raw = message(&[
        (&file("photo.jpg"), "one"),
        (&file("Photo.JPG"), "two"),
        (&file("../../etc/passwd"), "three"),
        // Backslashes in a quoted name are escapes; RFC 2231 keeps them.
        (
            "Content-Type: application/octet-stream\r\nContent-Disposition: attachment; filename*=utf-8''..%5C..%5CWindows%5Cevil.dll",
            "four",
        ),
        (&file("CON.txt"), "five"),
        (&file("a\u{1}b\u{7f}.txt"), "six"),
        (&file("invoice\u{202E}fdp.exe"), "seven"),
        (&file(&format!("{}.pdf", "x".repeat(400))), "eight"),
        ("Content-Type: application/octet-stream", "nine"),
        (&file(".."), "ten"),
    ]);
    let files = archive_files(&raw, 1 << 20).unwrap();
    assert_eq!(files.left_out, Vec::<u32>::new());
    let got = names(&files);
    assert_eq!(got[0], "photo.jpg");
    assert_eq!(got[1], "Photo (2).JPG");
    assert_eq!(got[2], "_.._etc_passwd");
    assert_eq!(got[3], "_.._Windows_evil.dll");
    assert_eq!(got[4], "_CON.txt");
    assert_eq!(got[5], "a_b_.txt");
    assert_eq!(got[6], "invoice_fdp.exe");
    assert_eq!(got[7].chars().count(), MAX_FILENAME_CHARS);
    assert_eq!(got[7].rsplit_once('.').map(|(_, ext)| ext), Some("pdf"));
    assert_eq!(got[8], "attachment");
    assert_eq!(got[9], "attachment (2)");
    for name in &got {
        assert!(!name.contains(['/', '\\', ':']), "{name}");
        assert!(!name.chars().any(char::is_control), "{name}");
        assert!(!name.starts_with('.'), "{name}");
    }
    let bodies: Vec<&[u8]> = files.files.iter().map(|(_, d)| d.as_slice()).collect();
    assert_eq!(bodies[0], b"one");
    assert_eq!(bodies[9], b"ten");
}

#[test]
fn the_zip_keeps_the_names_it_is_given() {
    let raw = message(&[(&file("a.txt"), "1"), (&file("A.TXT"), "2")]);
    let files = archive_files(&raw, 1 << 20).unwrap();
    let zip = store_zip(&files.files).unwrap();
    let text = String::from_utf8_lossy(&zip);
    assert!(text.contains("a.txt"));
    assert!(text.contains("A (2).TXT"));
    assert!(zip.starts_with(b"PK\x03\x04"));
}

#[test]
fn pictures_shown_in_the_text_stay_out() {
    let raw = message(&[
        (&file("a.pdf"), "pdf"),
        (
            "Content-Type: image/png\r\nContent-ID: <logo>\r\nContent-Disposition: inline; filename=\"logo.png\"",
            "png",
        ),
        (&file("b.pdf"), "pdf"),
    ]);
    let files = archive_files(&raw, 1 << 20).unwrap();
    assert_eq!(names(&files), ["a.pdf", "b.pdf"]);
}

#[test]
fn a_message_without_files_is_not_found() {
    let raw = message(&[]);
    let e = archive_files(&raw, 1 << 20).unwrap_err();
    assert!(matches!(e, Error::NotFound { .. }), "{e:?}");
    // Only a picture shown in the text: nothing listed either.
    let raw = message(&[(
        "Content-Type: image/png\r\nContent-ID: <logo>\r\nContent-Disposition: inline",
        "png",
    )]);
    assert!(matches!(
        archive_files(&raw, 1 << 20),
        Err(Error::NotFound { .. })
    ));
}

#[test]
fn more_files_or_bytes_than_one_zip_holds_are_refused_before_decoding() {
    let many: Vec<(String, &str)> = (0..=MAX_ARCHIVE_FILES)
        .map(|i| (file(&format!("f{i}.txt")), "x"))
        .collect();
    let parts: Vec<(&str, &str)> = many.iter().map(|(h, b)| (h.as_str(), *b)).collect();
    assert!(matches!(
        archive_files(&message(&parts), 1 << 20),
        Err(Error::AttachmentTooLarge { .. })
    ));
    // Exactly the limit is fine.
    assert_eq!(
        archive_files(&message(&parts[..MAX_ARCHIVE_FILES]), 1 << 20)
            .unwrap()
            .files
            .len(),
        MAX_ARCHIVE_FILES
    );
    let raw = message(&[(&file("a.txt"), "12345"), (&file("b.txt"), "67890")]);
    assert!(matches!(
        archive_files(&raw, 9),
        Err(Error::AttachmentTooLarge { .. })
    ));
    assert_eq!(archive_files(&raw, 10).unwrap().files.len(), 2);
}

#[test]
fn a_file_whose_bytes_do_not_fit_is_left_out_and_named() {
    use std::borrow::Cow;
    // The listed sizes are estimates; the decoded bytes decide. A file that
    // would take the total over the limit is left out, by its index, and a
    // later one that fits is still taken.
    let (kept, left_out) = take_within(
        [
            (0, "a.txt", Cow::Owned(vec![1u8; 6])),
            (2, "b.txt", Cow::Owned(vec![2u8; 5])),
            (3, "c.txt", Cow::Borrowed(&b"cccc"[..])),
            (5, "d.txt", Cow::Borrowed(&b""[..])),
        ],
        10,
    );
    assert_eq!(
        kept,
        vec![
            ("a.txt", vec![1u8; 6]),
            ("c.txt", b"cccc".to_vec()),
            ("d.txt", Vec::new())
        ]
    );
    assert_eq!(left_out, vec![2]);
    // Decoded base64 is what counts.
    let raw = message(&[
        (&file("a.txt"), "aaaa"),
        (
            "Content-Type: text/plain\r\nContent-Disposition: attachment; filename=\"b.txt\"\r\nContent-Transfer-Encoding: base64",
            "YmJiYg==",
        ),
    ]);
    let files = archive_files(&raw, 8).unwrap();
    assert_eq!(names(&files), ["a.txt", "b.txt"]);
    assert_eq!(files.files[1].1, b"bbbb");
    assert_eq!(files.left_out, Vec::<u32>::new());
}
