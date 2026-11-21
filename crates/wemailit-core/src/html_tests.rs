//! The sanitiser corpus (`api/html-mail-vectors.json`) and the general rules
//! every output must follow.

use std::cell::RefCell;
use std::collections::HashMap;

use html5ever::tendril::StrTendril;
use html5ever::tokenizer::{
    BufferQueue, TagKind, Token as HtmlToken, TokenSink, TokenSinkResult, Tokenizer, TokenizerOpts,
};
use serde_json::Value;

use super::*;

/// The engine's default limits.
pub(crate) fn limits() -> HtmlLimits {
    crate::engine::EngineLimits::default().html_limits()
}

/// A 1×1 PNG.
pub(crate) const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01\x08\x06\0\0\0\x1f\x15\xc4\x89\0\0\0\rIDATx\xdac\xf8\x0f\x00\x00\x01\x01\x00\x05\x18\xd8N\0\0\0\0IEND\xaeB`\x82";

fn inline_parts() -> HashMap<String, Vec<u8>> {
    HashMap::from([
        ("logo@example.org".to_owned(), PNG.to_vec()),
        (
            "vector@example.org".to_owned(),
            b"<svg xmlns=\"http://www.w3.org/2000/svg\" onload=\"alert(1)\"/>".to_vec(),
        ),
    ])
}

fn vectors() -> Vec<Value> {
    let all: Value =
        serde_json::from_str(include_str!("../../../api/html-mail-vectors.json")).unwrap();
    all["cases"].as_array().unwrap().clone()
}

/// The HTML of a case: given, or generated (`deep`, `repeat` × `times`).
pub(crate) fn case_html(case: &Value) -> String {
    if let Some(html) = case["html"].as_str() {
        return html.to_owned();
    }
    if let Some(depth) = case["deep"].as_u64() {
        let depth = usize::try_from(depth).unwrap();
        return format!("{}x{}", "<div>".repeat(depth), "</div>".repeat(depth));
    }
    let times = usize::try_from(case["times"].as_u64().unwrap()).unwrap();
    case["repeat"].as_str().unwrap().repeat(times)
}

fn problem_name(p: HtmlProblem) -> &'static str {
    match p {
        HtmlProblem::TooLarge => "too_large",
        HtmlProblem::TooComplex => "too_complex",
        HtmlProblem::TimedOut => "timed_out",
        HtmlProblem::Unsafe => "unsafe",
    }
}

/// A tag and its attributes (name, value).
type Tag = (String, Vec<(String, String)>);

/// Every tag and attribute of serialised HTML.
#[derive(Default)]
struct Collect {
    tags: RefCell<Vec<Tag>>,
}

impl TokenSink for Collect {
    type Handle = ();

    fn process_token(&self, token: HtmlToken, _line: u64) -> TokenSinkResult<()> {
        if let HtmlToken::TagToken(tag) = token {
            if tag.kind == TagKind::StartTag {
                self.tags.borrow_mut().push((
                    tag.name.to_string(),
                    tag.attrs
                        .iter()
                        .map(|a| (a.name.local.to_string(), a.value.to_string()))
                        .collect(),
                ));
            }
        }
        TokenSinkResult::Continue
    }
}

fn tags_of(html: &str) -> Vec<(String, Vec<(String, String)>)> {
    let tokenizer = Tokenizer::new(Collect::default(), TokenizerOpts::default());
    let queue = BufferQueue::default();
    queue.push_back(StrTendril::from(html));
    let _ = tokenizer.feed(&queue);
    tokenizer.end();
    tokenizer.sink.tags.take()
}

/// The rules every sanitised output follows, whatever the input. Returns what
/// is wrong.
pub(crate) fn rule_violations(out: &str) -> Vec<String> {
    let mut wrong = Vec::new();
    let lower = out.to_ascii_lowercase();
    for bad in [
        "<script",
        "<style",
        "<svg",
        "<math",
        "<iframe",
        "<object",
        "<embed",
        "<form",
        "<input",
        "<base",
        "<meta",
        "<link",
        "<template",
        "<noscript",
        "<!--",
    ] {
        if lower.contains(bad) {
            wrong.push(format!("contains {bad:?}"));
        }
    }
    let allowed = tag_attributes();
    for (tag, attrs) in tags_of(out) {
        if !TAGS.contains(&tag.as_str()) {
            wrong.push(format!("element {tag}"));
        }
        for (name, value) in attrs {
            // Text may say anything (it is escaped); attribute values may not.
            let lower_value = value.to_ascii_lowercase();
            for bad in [
                "javascript:",
                "vbscript:",
                "data:text",
                "data:image/svg",
                "expression(",
                "url(",
                "@import",
            ] {
                if lower_value.contains(bad) {
                    wrong.push(format!("{tag} {name} contains {bad:?}"));
                }
            }
            let ok = GENERIC_ATTRIBUTES.contains(&name.as_str())
                || allowed
                    .get(tag.as_str())
                    .is_some_and(|a| a.contains(name.as_str()))
                || (tag == "a" && (name == "target" || name == "rel"));
            if !ok || name.starts_with("on") {
                wrong.push(format!("attribute {tag} {name}"));
            }
            if tag == "a" && name == "title" {
                wrong.push("a title".into());
            }
            if name == "href"
                && !["http://", "https://", "mailto:"]
                    .iter()
                    .any(|s| value.starts_with(s))
            {
                wrong.push(format!("href {value}"));
            }
            if name == "src"
                && ![
                    "data:image/png;base64,",
                    "data:image/jpeg;base64,",
                    "data:image/gif;base64,",
                    "data:image/webp;base64,",
                ]
                .iter()
                .any(|s| value.starts_with(s))
            {
                wrong.push(format!("src {value}"));
            }
            if name == "style" && sanitize_style(&value) != value {
                wrong.push(format!("style {value} is not a fixed point"));
            }
        }
    }
    wrong
}

#[test]
fn the_corpus_is_sanitised_as_expected() {
    let cases = vectors();
    assert!(cases.len() > 100, "the corpus has {} cases", cases.len());
    let mut wrong = Vec::new();
    for case in &cases {
        let name = case["name"].as_str().unwrap();
        let html = case_html(case);
        let result = sanitize(&html, inline_parts(), limits());
        if let Some(expected) = case["problem"].as_str() {
            match result {
                Err(p) if problem_name(p) == expected => {}
                other => wrong.push(format!("{name}: expected {expected}, got {other:?}")),
            }
            continue;
        }
        let safe = match result {
            Ok(s) => s,
            Err(p) => {
                wrong.push(format!("{name}: refused ({p:?})"));
                continue;
            }
        };
        let out = &safe.html;
        for v in rule_violations(out) {
            wrong.push(format!("{name}: {v} in {out:?}"));
        }
        if let Some(exact) = case["exact"].as_str() {
            if out != exact {
                wrong.push(format!("{name}: got {out:?}, expected {exact:?}"));
            }
        }
        let lower = out.to_lowercase();
        for s in case["contains"].as_array().into_iter().flatten() {
            let s = s.as_str().unwrap();
            if !lower.contains(&s.to_lowercase()) {
                wrong.push(format!("{name}: {s:?} missing from {out:?}"));
            }
        }
        for s in case["absent"].as_array().into_iter().flatten() {
            let s = s.as_str().unwrap();
            if lower.contains(&s.to_lowercase()) {
                wrong.push(format!("{name}: {s:?} present in {out:?}"));
            }
        }
        if let Some(n) = case["remote"].as_u64() {
            if u64::from(safe.remote_images_blocked) != n {
                wrong.push(format!(
                    "{name}: {} remote images blocked, expected {n}",
                    safe.remote_images_blocked
                ));
            }
        }
        if let Some(n) = case["removed"].as_u64() {
            if u64::from(safe.images_removed) != n {
                wrong.push(format!(
                    "{name}: {} images removed, expected {n}",
                    safe.images_removed
                ));
            }
        }
        // Idempotent: sanitising the output again changes nothing (and passes).
        match sanitize(out, HashMap::new(), limits()) {
            Ok(again) if again.html == *out => {}
            other => wrong.push(format!("{name}: not idempotent: {other:?}")),
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn deeply_nested_input_does_not_overflow_the_stack() {
    // Far deeper than the limit, on a small stack: refused, never a crash.
    let child = std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(|| {
            let depth = 20_000;
            let html = format!(
                "{}x{}",
                "<div><span>".repeat(depth),
                "</span></div>".repeat(depth)
            );
            sanitize(&html, HashMap::new(), limits())
        })
        .unwrap();
    assert_eq!(child.join().unwrap(), Err(HtmlProblem::TooComplex));
}

/// The quadratic case of the HTML tree builder (every start tag walks the open
/// elements) is refused by the linear estimate before the tree builder runs.
#[test]
fn input_too_deep_for_the_tree_builder_is_refused_quickly() {
    let l = limits();
    let html = "<div>".repeat(l.max_html_bytes / 5);
    let started = std::time::Instant::now();
    assert_eq!(
        sanitize(&html, HashMap::new(), l),
        Err(HtmlProblem::TooComplex)
    );
    // Linear: well under a second even unoptimised (the tree builder would
    // take minutes).
    assert!(started.elapsed() < std::time::Duration::from_secs(10));
    // Unclosed paragraphs, list items and cells are siblings, not nesting.
    let flat = "<p>a<ul><li>b<li>c</ul><table><tr><td>d<td>e<tr><td>f</table>".repeat(2000);
    assert!(precheck(&flat).1 < 8, "{:?}", precheck(&flat));
    // Raw text is not markup.
    assert_eq!(precheck("<style><div><div><div></style>"), (1, 1));
}

#[test]
fn nesting_up_to_the_limit_is_kept() {
    let l = limits();
    let html = format!(
        "{}x{}",
        "<div>".repeat(l.max_depth),
        "</div>".repeat(l.max_depth)
    );
    assert!(sanitize(&html, HashMap::new(), l).is_ok());
    let html = format!(
        "{}x{}",
        "<div>".repeat(l.max_depth + 1),
        "</div>".repeat(l.max_depth + 1)
    );
    assert_eq!(
        sanitize(&html, HashMap::new(), l),
        Err(HtmlProblem::TooComplex)
    );
}

#[test]
fn image_size_limits_apply_each_and_together() {
    let big = {
        let mut v = PNG.to_vec();
        v.resize(1000, 0);
        v
    };
    let inline = HashMap::from([("a".to_owned(), big.clone()), ("b".to_owned(), big)]);
    let small = HtmlLimits {
        max_image_bytes: 999,
        ..limits()
    };
    let r = sanitize("<img src=\"cid:a\">", inline.clone(), small).unwrap();
    assert_eq!((r.images_removed, r.html.as_str()), (1, "<img>"));
    let total = HtmlLimits {
        max_images_total: 1500,
        ..limits()
    };
    let r = sanitize("<img src=\"cid:a\"><img src=\"cid:b\">", inline, total).unwrap();
    assert_eq!(r.images_removed, 1, "{}", r.html);
    assert_eq!(r.html.matches("data:image/png").count(), 1);
    // A data URL too long to fit is refused before it is decoded.
    let huge = format!(
        "<img src=\"data:image/png;base64,{}\">",
        "A".repeat(small.max_image_bytes * 2)
    );
    let r = sanitize(&huge, HashMap::new(), small).unwrap();
    assert_eq!((r.images_removed, r.html.as_str()), (1, "<img>"));
}

#[test]
fn cid_references_match_content_ids_as_mail_programs_do() {
    let inline = HashMap::from([("Logo.Part@Example.org".to_owned(), PNG.to_vec())]);
    for src in [
        "cid:Logo.Part@Example.org",
        "CID:logo.part@example.org",
        "cid:Logo.Part%40Example.org",
        "cid:%3CLogo.Part@Example.org%3E",
    ] {
        let r = sanitize(&format!("<img src=\"{src}\">"), inline.clone(), limits()).unwrap();
        assert!(
            r.html.contains("data:image/png;base64,"),
            "{src}: {}",
            r.html
        );
    }
}

#[test]
fn raster_types_are_sniffed_from_the_bytes() {
    assert_eq!(raster_type(PNG), Some("image/png"));
    assert_eq!(raster_type(b"\xff\xd8\xff\xe0rest"), Some("image/jpeg"));
    assert_eq!(raster_type(b"GIF89a...."), Some("image/gif"));
    assert_eq!(raster_type(b"RIFF\0\0\0\0WEBPVP8 "), Some("image/webp"));
    for bad in [
        &b"<svg xmlns='http://www.w3.org/2000/svg'/>"[..],
        b"<?xml version='1.0'?><svg/>",
        b"%PDF-1.4",
        b"GIF8",
        b"RIFF\0\0\0\0WAVE",
        b"",
    ] {
        assert_eq!(raster_type(bad), None, "{bad:?}");
    }
}

#[test]
fn links_are_parsed_and_limited_to_three_schemes() {
    assert_eq!(
        safe_link("HTTPS://Example.ORG/a b").as_deref(),
        Some("https://example.org/a%20b")
    );
    assert_eq!(
        safe_link(" https://example.org/\n").as_deref(),
        Some("https://example.org/")
    );
    for bad in [
        "javascript:alert(1)",
        "java\nscript:alert(1)",
        "\u{1}javascript:alert(1)",
        "data:text/html,x",
        "vbscript:x",
        "file:///c:/x",
        "blob:https://example.org/x",
        "//example.org/",
        "/relative",
        "https://user:pass@example.org/",
        "https://user@example.org/",
        "ftp://example.org/",
        "https:///",
        "cid:x",
    ] {
        assert_eq!(safe_link(bad), None, "{bad:?}");
    }
}

#[test]
fn styles_keep_only_checked_declarations() {
    let cases = [
        ("color: red", "color:red"),
        ("COLOR:RED;", "color:red"),
        ("color:#ABC", "color:#abc"),
        ("margin:0 auto", "margin:0 auto"),
        ("padding:  1px   2px", "padding:1px 2px"),
        ("line-height:1.5", "line-height:1.5"),
        ("font-size:12PX", "font-size:12px"),
        ("width:33.333%", "width:33.333%"),
        ("font-family:Arial,Helvetica", "font-family:arial,helvetica"),
        ("border:1px solid #cccccc", "border:1px solid #cccccc"),
        ("display:none", "display:none"),
        ("color:hsl(120deg, 50%, 50%)", "color:hsl(120deg,50%,50%)"),
        ("color:rgb(0 0 0 / 50%)", "color:rgb(0 0 0 / 50%)"),
        ("position:fixed", ""),
        ("top:0", ""),
        ("z-index:9", ""),
        (
            "color:red;position:absolute;font-weight:700",
            "color:red;font-weight:700",
        ),
        ("width:-1px", ""),
        ("margin:-1em", ""),
        ("width:1e5px", ""),
        ("width:+5px", ""),
        ("width:5vw", ""),
        ("height:2001px", ""),
        ("color:red !important", ""),
        ("color:expression(alert(1))", ""),
        ("background:red", ""),
        ("background-image:url(x)", ""),
        ("list-style:url(x)", ""),
        ("color:\\72 ed", ""),
        ("color:'red'", ""),
        ("font-family:'a;b'", ""),
        ("display:-webkit-box", ""),
        ("display:contents", ""),
        ("color:attr(x)", ""),
        ("color:rgb(1,2,url(x))", ""),
        ("color:rgb(-1,2,3)", ""),
        ("color", ""),
        ("color:", ""),
        (":red", ""),
        ("}", ""),
        ("color:red;}", "color:red"),
    ];
    for (input, expected) in cases {
        assert_eq!(sanitize_style(input), expected, "{input:?}");
        // A fixed point.
        let out = sanitize_style(input);
        assert_eq!(sanitize_style(&out), out, "{input:?}");
    }
    assert_eq!(sanitize_style(&"color:red;".repeat(500)), "");
    let many = "color:red;".repeat(100);
    assert_eq!(
        sanitize_style(&many).matches("color").count(),
        MAX_DECLARATIONS
    );
}

#[test]
fn random_ascii_soup_never_breaks_the_rules() {
    // A small deterministic fuzz: fragments of markup glued at random.
    let pieces = [
        "<",
        ">",
        "</",
        "/>",
        "=",
        "\"",
        "'",
        "`",
        "a",
        "img",
        "svg",
        "math",
        "style",
        "script",
        "table",
        "tr",
        "td",
        "form",
        "noscript",
        "template",
        "select",
        "option",
        "textarea",
        "title",
        "iframe",
        " ",
        "\n",
        "\t",
        "\0",
        "src",
        "href",
        "onerror",
        "javascript:",
        "data:",
        "https://x.example/",
        "cid:logo@example.org",
        "<!--",
        "-->",
        "<![CDATA[",
        "]]>",
        "&",
        "#",
        ";",
        "&#x3c;",
        "&lt;",
        "alert(1)",
        "style=",
        "url(",
        "p",
        "b",
        "div",
        "xmp",
        "plaintext",
        "mglyph",
        "malignmark",
        "foreignObject",
        "desc",
        "annotation-xml",
        "encoding=text/html",
    ];
    let mut seed: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    for round in 0..1500 {
        let len = 5 + usize::try_from(next() % 60).unwrap();
        let html: String = (0..len)
            .map(|_| pieces[usize::try_from(next()).unwrap() % pieces.len()])
            .collect();
        match sanitize(&html, inline_parts(), limits()) {
            Ok(safe) => {
                let wrong = rule_violations(&safe.html);
                assert!(
                    wrong.is_empty(),
                    "round {round}: {html:?} -> {:?}: {wrong:?}",
                    safe.html
                );
            }
            Err(HtmlProblem::Unsafe) => {} // refused: the plain text is shown
            Err(p) => panic!("round {round}: {html:?}: {p:?}"),
        }
    }
}
