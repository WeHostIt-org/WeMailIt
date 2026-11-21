//! The sanitiser corpus (`api/html-mail-vectors.json`) and the general rules
//! every output must follow.

use std::cell::RefCell;
use std::collections::HashMap;
use std::time::Instant;

use html5ever::tendril::StrTendril;
use html5ever::tokenizer::{
    BufferQueue, TagKind, Token as HtmlToken, TokenSink, TokenSinkResult, Tokenizer, TokenizerOpts,
};
use serde_json::Value;

use super::*;

/// [`super::sanitize`] with a deadline a minute away.
fn sanitize(
    html: &str,
    inline: HashMap<String, Vec<u8>>,
    limits: HtmlLimits,
) -> Result<SafeHtml, HtmlProblem> {
    super::sanitize(
        html,
        inline,
        limits,
        Instant::now() + std::time::Duration::from_secs(60),
    )
}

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
/// elements) is refused by the bounded run before `ammonia` builds anything.
#[test]
fn input_too_deep_for_the_tree_builder_is_refused_quickly() {
    let l = limits();
    let html = "<div>".repeat(l.max_html_bytes / 5);
    let started = Instant::now();
    assert_eq!(
        sanitize(&html, HashMap::new(), l),
        Err(HtmlProblem::TooComplex)
    );
    // Stopped at twice the depth limit: well under a second even unoptimised
    // (the whole tree builder run would take minutes).
    assert!(started.elapsed() < std::time::Duration::from_secs(5));
    // Unclosed paragraphs, list items and cells are siblings, not nesting.
    let flat = "<p>a<ul><li>b<li>c</ul><table><tr><td>d<td>e<tr><td>f</table>".repeat(2000);
    assert!(run_shape(&flat).unwrap().depth < 8);
    // Raw text is not markup.
    assert_eq!(
        run_shape("<style><div><div><div></style>").unwrap().depth,
        1
    );
}

/// Bounds far away, to measure.
fn unbounded() -> bound::Bounds {
    bound::Bounds {
        max_nodes: usize::MAX / 2,
        max_depth: usize::MAX / 2,
        deadline: Instant::now() + std::time::Duration::from_secs(600),
    }
}

fn run_shape(html: &str) -> Result<bound::Shape, bound::Stop> {
    bound::run(html, unbounded())
}

/// `<p><b title=1></p><p><b title=2></p>…`: each `</p>` closes the `<b>` but
/// leaves it among the active formatting elements, and each later `<b>`
/// recreates all of them (they differ in their attributes, so the limit of
/// three identical ones does not apply). Round k creates k elements.
fn reconstruction_rounds(rounds: usize) -> String {
    use std::fmt::Write as _;
    (1..=rounds).fold(String::new(), |mut s, i| {
        let _ = write!(s, "<p><b title={i}></p>");
        s
    })
}

#[test]
fn formatting_reconstruction_is_counted_and_stopped_at_the_bound() {
    // What the tree builder really does: quadratic in the input.
    let r = 100;
    let shape = run_shape(&reconstruction_rounds(r)).unwrap();
    // The context element, the root, R paragraphs and R(R+1)/2 `b`.
    assert_eq!(shape.nodes, 2 + r + r * (r + 1) / 2);
    assert_eq!(shape.depth, r + 1);
    // Bounded: the sink stops recording at the bound and the parser is fed at
    // most one more chunk.
    let bounds = bound::Bounds {
        max_nodes: 1000,
        max_depth: usize::MAX / 2,
        deadline: Instant::now() + std::time::Duration::from_secs(60),
    };
    let (result, recorded, created) = bound::run_measured(&reconstruction_rounds(2000), bounds);
    assert_eq!(result, Err(bound::Stop::Nodes));
    assert!(recorded <= 1001, "{recorded} nodes recorded");
    // Unbounded, 2000 rounds create two million; one chunk (at most ~60
    // rounds here) past the bound creates far fewer.
    assert!(created < 1000 + 60 * 120, "{created} nodes created");
    // Through the sanitiser, with the default limits: 1000 rounds (20 KB)
    // would create half a million elements; refused within milliseconds.
    let started = Instant::now();
    assert_eq!(
        sanitize(&reconstruction_rounds(1000), HashMap::new(), limits()),
        Err(HtmlProblem::TooComplex)
    );
    assert!(
        started.elapsed() < std::time::Duration::from_secs(2),
        "{:?}",
        started.elapsed()
    );
}

/// Foreign content: inside `<svg>`, `<style>`, `<plaintext>` and the like are
/// ordinary elements, and the next HTML start tag leaves the foreign content
/// again, so the rest of the document is markup (a tokenizer-only estimate
/// read it all as text).
#[test]
fn raw_text_names_inside_svg_do_not_hide_markup() {
    let depth = 20_000;
    for name in [
        "plaintext",
        "style",
        "title",
        "textarea",
        "iframe",
        "noembed",
        "xmp",
        "script",
    ] {
        let shape = run_shape(&format!("<svg><{name}>{}", "<div>".repeat(10))).unwrap();
        assert!(shape.depth >= 10, "{name}: {shape:?}");
        let html = format!("<svg><{name}>{}", "<div>".repeat(depth));
        let started = Instant::now();
        let (result, recorded, _) = bound::run_measured(
            &html,
            bound::Bounds {
                max_nodes: 100_000,
                max_depth: 512,
                deadline: Instant::now() + std::time::Duration::from_secs(60),
            },
        );
        assert_eq!(result, Err(bound::Stop::Depth), "{name}");
        assert!(recorded < 600, "{name}: {recorded}");
        assert_eq!(
            sanitize(&html, HashMap::new(), limits()),
            Err(HtmlProblem::TooComplex),
            "{name}"
        );
        assert!(
            started.elapsed() < std::time::Duration::from_secs(2),
            "{name}: {:?}",
            started.elapsed()
        );
    }
}

#[test]
fn moved_nodes_get_their_new_depth() {
    // The adoption agency algorithm moves the `div` (and what is in it) under a
    // new `b`; foster parenting moves elements out of a table.
    let shape = run_shape("<b><div><i><u>x</b>y</u></i></div>").unwrap();
    assert!(shape.depth >= 4, "{shape:?}");
    let shape =
        run_shape("<table><tr><td><b><table><tr><td>x</td></tr></table></b></td></tr></table>")
            .unwrap();
    assert!(shape.depth >= 7, "{shape:?}");
    // The result is never larger or deeper than what the bounded run saw.
    for html in [
        "<b><div><i><u>x</b>y</u></i></div>",
        "<a><p><a>x</a></p></a><table><b>y<tr><td>z</table>",
        "<template><div><div>x</div></div></template><div>y</div>",
        "<table><b><tr><td>a</td></tr>b</b><i>c</table>",
    ] {
        let seen = run_shape(html).unwrap();
        let out = sanitize(html, HashMap::new(), limits()).unwrap();
        let (elements, depth) = measure(&out.html);
        assert!(depth <= seen.depth, "{html}: {seen:?} {out:?}");
        assert!(elements <= seen.nodes, "{html}: {seen:?} {out:?}");
    }
}

#[test]
fn the_deadline_stops_the_sanitiser() {
    let past = Instant::now();
    assert_eq!(
        bound::run(
            "<p>x</p>",
            bound::Bounds {
                deadline: past,
                ..unbounded()
            }
        ),
        Err(bound::Stop::Deadline)
    );
    assert_eq!(
        super::sanitize("<p>x</p>", HashMap::new(), limits(), past),
        Err(HtmlProblem::TimedOut)
    );
}

/// The bounded run must be the parser `ammonia` uses, or its counts would not
/// apply to `ammonia`.
#[test]
fn ammonia_uses_the_same_html5ever() {
    let lock = include_str!("../../../Cargo.lock").replace("\r\n", "\n");
    let html5ever_of = |package: &str| -> Vec<String> {
        lock.split("[[package]]")
            .find(|block| block.contains(&format!("name = \"{package}\"\n")))
            .unwrap()
            .lines()
            .filter(|l| l.trim_start().starts_with("\"html5ever"))
            .map(|l| l.trim().trim_end_matches(',').to_owned())
            .collect()
    };
    let ours = html5ever_of("wemailit-core");
    assert_eq!(ours.len(), 1, "{ours:?}");
    assert_eq!(html5ever_of("ammonia"), ours);
}

#[test]
fn several_leading_line_feeds_in_pre_settle() {
    // The parser drops one leading line feed per pass.
    for n in 1..=4 {
        let html = format!("<pre>{}x</pre>", "\n".repeat(n));
        let out = sanitize(&html, HashMap::new(), limits()).unwrap();
        assert_eq!(out.html, "<pre>x</pre>", "{n}");
    }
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

/// A PNG header declaring `w` × `h`, with an optional `acTL` chunk of
/// `frames` (no real image data: only the header is read).
fn png_header(w: u32, h: u32, frames: Option<u32>) -> Vec<u8> {
    let mut d = b"\x89PNG\r\n\x1a\n".to_vec();
    d.extend_from_slice(&13u32.to_be_bytes());
    d.extend_from_slice(b"IHDR");
    d.extend_from_slice(&w.to_be_bytes());
    d.extend_from_slice(&h.to_be_bytes());
    d.extend_from_slice(&[8, 6, 0, 0, 0, 0, 0, 0, 0]);
    if let Some(n) = frames {
        d.extend_from_slice(&8u32.to_be_bytes());
        d.extend_from_slice(b"acTL");
        d.extend_from_slice(&n.to_be_bytes());
        d.extend_from_slice(&[0; 8]);
    }
    d.extend_from_slice(&0u32.to_be_bytes());
    d.extend_from_slice(b"IDAT");
    d.extend_from_slice(&[0; 4]);
    d
}

fn jpeg_header(w: u16, h: u16) -> Vec<u8> {
    let mut d = vec![0xFF, 0xD8, 0xFF, 0xE0, 0, 4, 0, 0];
    d.extend_from_slice(&[0xFF, 0xC0, 0, 11, 8]);
    d.extend_from_slice(&h.to_be_bytes());
    d.extend_from_slice(&w.to_be_bytes());
    d.extend_from_slice(&[1, 1, 0x11, 0]);
    d
}

fn gif(w: u16, h: u16, frames: usize) -> Vec<u8> {
    let mut d = b"GIF89a".to_vec();
    d.extend_from_slice(&w.to_le_bytes());
    d.extend_from_slice(&h.to_le_bytes());
    d.extend_from_slice(&[0, 0, 0]);
    for _ in 0..frames {
        // Graphic control extension, then an image descriptor with one data block.
        d.extend_from_slice(&[0x21, 0xF9, 4, 0, 0, 0, 0, 0]);
        d.push(0x2C);
        d.extend_from_slice(&[0, 0, 0, 0]);
        d.extend_from_slice(&w.to_le_bytes());
        d.extend_from_slice(&h.to_le_bytes());
        d.extend_from_slice(&[0, 2, 1, 0, 0]);
    }
    d.push(0x3B);
    d
}

fn webp(chunk: [u8; 4], payload: &[u8]) -> Vec<u8> {
    let mut d = b"RIFF\0\0\0\0WEBP".to_vec();
    d.extend_from_slice(&chunk);
    d.extend_from_slice(&u32::try_from(payload.len()).unwrap().to_le_bytes());
    d.extend_from_slice(payload);
    d
}

#[test]
fn images_are_judged_by_the_size_their_header_declares() {
    use super::image::fits;
    // Within the limits.
    assert!(fits(PNG));
    assert!(fits(&png_header(8192, 4096, None)));
    assert!(fits(&png_header(100, 100, Some(10))));
    assert!(fits(&jpeg_header(640, 480)));
    assert!(fits(&gif(320, 200, 1)));
    assert!(fits(&gif(320, 200, 50)));
    let vp8 = [0, 0, 0, 0x9D, 0x01, 0x2A, 0x80, 0x02, 0xE0, 0x01];
    assert!(fits(&webp(*b"VP8 ", &vp8)));
    // 640 × 480 lossless: (w-1) | (h-1) << 14.
    let bits: u32 = 0x27F | (0x1DF << 14);
    let mut lossless = vec![0x2F];
    lossless.extend_from_slice(&bits.to_le_bytes());
    assert!(fits(&webp(*b"VP8L", &lossless)));
    let mut extended = vec![0, 0, 0, 0];
    extended.extend_from_slice(&[0x7F, 0x02, 0x00, 0xDF, 0x01, 0x00]);
    assert!(fits(&webp(*b"VP8X", &extended)));
    // Tiny files declaring huge pictures, too many frames, or nothing readable.
    for (name, bad) in [
        ("png 65535 square", png_header(65_535, 65_535, None)),
        ("png too wide", png_header(8193, 1, None)),
        ("png 50 megapixels", png_header(8000, 6250, None)),
        ("png zero", png_header(0, 10, None)),
        ("apng many frames", png_header(100, 100, Some(1000))),
        (
            "png without IHDR",
            b"\x89PNG\r\n\x1a\n\0\0\0\rIHDX".to_vec(),
        ),
        ("png truncated", png_header(10, 10, None)[..22].to_vec()),
        ("jpeg 65535 square", jpeg_header(65_535, 65_535)),
        ("jpeg without frame", vec![0xFF, 0xD8, 0xFF, 0xDA, 0, 2]),
        ("jpeg truncated", vec![0xFF, 0xD8, 0xFF]),
        ("gif 65535 square", gif(65_535, 65_535, 1)),
        ("gif many frames", gif(10, 10, 1000)),
        ("gif without frames", gif(10, 10, 0)),
        ("gif garbage block", {
            let mut g = gif(10, 10, 1);
            g.insert(13, 0x99);
            g
        }),
        (
            "webp lossy 16383 square",
            webp(
                *b"VP8 ",
                &[0, 0, 0, 0x9D, 0x01, 0x2A, 0xFF, 0x3F, 0xFF, 0x3F],
            ),
        ),
        (
            "webp animated flag",
            webp(*b"VP8X", &[0x02, 0, 0, 0, 9, 0, 0, 9, 0, 0]),
        ),
        ("webp animation chunk", {
            let mut w = webp(*b"VP8X", &[0, 0, 0, 0, 9, 0, 0, 9, 0, 0]);
            w.extend_from_slice(b"ANMF\x04\0\0\0abcd");
            w
        }),
        ("webp unknown chunk", webp(*b"VP9 ", &[0; 10])),
    ] {
        assert!(!fits(&bad), "{name}");
    }
}

#[test]
fn oversized_images_count_as_could_not_be_shown() {
    let inline = HashMap::from([
        ("big".to_owned(), png_header(65_535, 65_535, None)),
        ("ok".to_owned(), PNG.to_vec()),
    ]);
    let r = sanitize(
        "<img src=\"cid:big\" alt=b><img src=\"cid:ok\">",
        inline,
        limits(),
    )
    .unwrap();
    assert_eq!(r.images_removed, 1);
    assert!(
        r.html
            .starts_with("<img alt=\"b\"><img src=\"data:image/png;base64,"),
        "{}",
        r.html
    );
}

#[test]
fn long_links_lose_their_address() {
    let path = "a".repeat(MAX_HREF_BYTES);
    let long = format!("https://example.org/{path}");
    assert_eq!(safe_link(&long), None);
    let fits = format!("https://example.org/{}", &path[..MAX_HREF_BYTES - 20]);
    assert_eq!(safe_link(&fits).as_deref(), Some(fits.as_str()));
    let out = sanitize(
        &format!("<a href=\"{long}\">x</a>"),
        HashMap::new(),
        limits(),
    )
    .unwrap();
    assert!(!out.html.contains("href"), "{}", out.html);
    assert_eq!(
        safe_link("mailto:ada@example.org?subject=a&body=b").as_deref(),
        Some("mailto:ada@example.org")
    );
    assert_eq!(safe_link("mailto:?subject=a"), None);
}
