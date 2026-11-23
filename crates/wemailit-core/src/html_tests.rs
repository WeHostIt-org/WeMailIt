//! The sanitiser corpus (`api/html-mail-vectors.json`) and the general rules
//! every output must follow.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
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
    inline: impl IntoIterator<Item = (String, Vec<u8>)>,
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
    let prefix = case["prefix"].as_str().unwrap_or_default();
    format!("{prefix}{}", case["repeat"].as_str().unwrap().repeat(times))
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
    assert!(started.elapsed() < std::time::Duration::from_secs(25));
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
        max_attributes: usize::MAX / 2,
        max_attribute_bytes: usize::MAX / 2,
        max_element_attributes: usize::MAX / 2,
        max_steps: usize::MAX / 2,
        max_errors: usize::MAX / 2,
        max_escape_scan: u64::MAX / 2,
        deadline: Instant::now() + std::time::Duration::from_secs(600),
    }
}

fn run_shape(html: &str) -> Result<bound::Shape, bound::Stop> {
    bound::run(html, unbounded())
}

/// `<p><b lang=l1></p><p><b lang=l2></p>…`: each `</p>` closes the `<b>` but
/// leaves it among the active formatting elements, and each later `<b>`
/// recreates all of them (they differ in their attributes, so the limit of
/// three identical ones does not apply). Round k creates k elements. (`lang`
/// is allowed, so the pre-filter keeps it; with an attribute it drops, the
/// `<b>`s would be identical and the tree builder would keep three.)
fn reconstruction_rounds(rounds: usize) -> String {
    use std::fmt::Write as _;
    (1..=rounds).fold(String::new(), |mut s, i| {
        let _ = write!(s, "<p><b lang=l{i}></p>");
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
        deadline: Instant::now() + std::time::Duration::from_secs(60),
        ..unbounded()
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
        started.elapsed() < std::time::Duration::from_secs(10),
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
                ..unbounded()
            },
        );
        assert_eq!(result, Err(bound::Stop::Depth), "{name}");
        assert!(recorded < 600, "{name}: {recorded}");
        // The pre-filter reads what follows these names as text (it does not
        // know the namespace), so here the `div`s are escaped text inside the
        // `svg`, which is removed: nothing is shown, quickly.
        assert_eq!(
            sanitize(&html, HashMap::new(), limits()).map(|s| s.html),
            Ok(String::new()),
            "{name}"
        );
        assert!(
            started.elapsed() < std::time::Duration::from_secs(10),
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
fn link_hosts_are_plain_names_or_ip_addresses() {
    for (href, kept) in [
        ("https://example.org/", "https://example.org/"),
        ("https://mail-1.example.org/", "https://mail-1.example.org/"),
        ("https://bücher.example/", "https://xn--bcher-kva.example/"),
        (
            "https://xn--bcher-kva.example/",
            "https://xn--bcher-kva.example/",
        ),
        ("https://192.0.2.1:8443/x", "https://192.0.2.1:8443/x"),
        ("https://[2001:db8::1]/", "https://[2001:db8::1]/"),
        ("http://example.org./", "http://example.org./"),
    ] {
        assert_eq!(safe_link(href).as_deref(), Some(kept), "{href}");
    }
    // Characters the URL standard lets through in a host name.
    for bad in [
        "https://a_b.example/",
        "https://ex!ample.org/",
        "https://a~b.example/",
        "https://a$b.example/",
        "https://a&b.example/",
        "https://a'b.example/",
        "https://a(b).example/",
        "https://a*b.example/",
        "https://a+b.example/",
        "https://a,b.example/",
        "https://a;b.example/",
        "https://a=b.example/",
        "https://a`b.example/",
        "https://a{b}.example/",
        "https://a\"b.example/",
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

// ------------------------------------------------- attributes, images, links

/// `<p><b a0 … a(n-1)>x` followed by `<p>x` `r` times: every `x` recreates
/// the `<b>` with all its attributes.
fn attribute_copies(n: usize, r: usize) -> String {
    use std::fmt::Write as _;
    let mut s = String::from("<p><b");
    for i in 0..n {
        let _ = write!(s, " a{i}");
    }
    s.push_str(">x");
    s.push_str(&"<p>x".repeat(r));
    s
}

/// The bounded run charges every element, copies included, for its
/// attributes, and stops at the totals and at the count per element.
#[test]
fn attribute_copies_are_charged_and_stopped() {
    // Six `<b>` (the first and five copies) of ten two-byte names.
    let shape = run_shape(&attribute_copies(10, 5)).unwrap();
    assert_eq!((shape.attributes, shape.attribute_bytes), (60, 120));
    // `<html>` again adds missing attributes to the root: charged too.
    let shape = run_shape("<html a=1 b=2><html c=3>").unwrap();
    assert_eq!((shape.attributes, shape.attribute_bytes), (3, 6));
    let bounded = |max_attributes, max_attribute_bytes, max_element_attributes| bound::Bounds {
        max_attributes,
        max_attribute_bytes,
        max_element_attributes,
        ..unbounded()
    };
    // The count: 101 copies of 100 attributes.
    let html = attribute_copies(100, 100);
    assert_eq!(
        bound::run(&html, bounded(1000, usize::MAX, 256)),
        Err(bound::Stop::Attributes)
    );
    // The bytes, at twice the input as `clean` sets them.
    assert_eq!(
        bound::run(&html, bounded(usize::MAX, 2 * html.len(), 256)),
        Err(bound::Stop::Attributes)
    );
    // One element with too many.
    assert_eq!(
        bound::run(
            &attribute_copies(300, 0),
            bounded(usize::MAX, usize::MAX, 256)
        ),
        Err(bound::Stop::Attributes)
    );
    // Ordinary markup is far within: attributes at most the input's bytes.
    let mail = "<table width=600 cellpadding=0><tr><td style=\"color:#333\" align=left>\
                <a href=\"https://example.org/\"><img src=\"cid:a\" alt=\"Logo\" width=10>\
                </a></td></tr></table>"
        .repeat(50);
    let shape = run_shape(&mail).unwrap();
    assert!(shape.attribute_bytes < mail.len(), "{shape:?}");
}

/// Many distinct formatting elements with long attribute lists, then bare
/// ones: each bare one compares (copying and sorting) the lists of all
/// earlier ones, work the sink cannot interrupt. The per-element cap stops it
/// at the first long list, and the work after the stop is one small chunk.
#[test]
fn long_attribute_lists_on_formatting_elements_stop_the_run_early() {
    use std::fmt::Write as _;
    let mut html = String::new();
    for k in 0..100 {
        html.push_str("<b");
        for i in 0..600 {
            let _ = write!(html, " a{i}");
        }
        let _ = write!(html, " k{k}>");
    }
    html.push_str(&"<b>".repeat(300));
    let started = Instant::now();
    let (result, _, created) = bound::run_measured(
        &html,
        bound::Bounds {
            max_element_attributes: 256,
            ..unbounded()
        },
    );
    assert_eq!(result, Err(bound::Stop::Attributes));
    // The fragment's root, the first `<b>`, and what one chunk adds.
    assert!(created <= 3, "{created}");
    assert!(
        started.elapsed() < std::time::Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );
    // Through the sanitiser the pre-filter drops those attributes: identical
    // `<b>`s compare in no time.
    let started = Instant::now();
    let r = sanitize(&html, HashMap::new(), limits());
    assert!(
        matches!(r, Ok(_) | Err(HtmlProblem::TooComplex)),
        "{:?}",
        r.map(|s| s.html.len())
    );
    assert!(
        started.elapsed() < std::time::Duration::from_secs(10),
        "{:?}",
        started.elapsed()
    );
}

/// The allowed attribute names of the pre-filter, all tags together.
fn filter_names() -> HashSet<&'static str> {
    let mut names: HashSet<&'static str> = GENERIC_ATTRIBUTES.iter().copied().collect();
    for attrs in tag_attributes().values() {
        names.extend(attrs.iter().copied());
    }
    names.insert("encoding");
    names
}

fn filtered(html: &str) -> filter::Filtered {
    filter::run(html, Instant::now() + std::time::Duration::from_secs(60)).unwrap()
}

#[test]
fn the_pre_filter_keeps_only_attributes_the_sanitiser_can_keep() {
    let out =
        filtered("<p onclick=x() id=a class=b style=\"color:red\" data-x=1>a&amp;b &lt;c&gt;</p>");
    assert_eq!(out.html, "<p style=\"color:red\">a&amp;b &lt;c&gt;</p>");
    assert_eq!(out.dropped, 4);
    // Per tag: `href` on `a` only; `img` attributes on `image` (read as
    // `img`); `encoding` on `annotation-xml`; nothing on unknown elements.
    assert_eq!(
        filtered("<a href=\"https://x.example/\" src=y><p href=z><image src=\"cid:a\" alt='\"'>")
            .html,
        "<a href=\"https://x.example/\"><p><image src=\"cid:a\" alt=\"&quot;\">"
    );
    assert_eq!(
        filtered("<math><annotation-xml encoding=\"text/html\" dir=rtl><custom dir=rtl lang=en>")
            .html,
        "<math><annotation-xml encoding=\"text/html\"><custom>"
    );
    // Comments, doctypes, processing instructions and CDATA are dropped.
    assert_eq!(
        filtered("<!doctype html><!-- c --><?php x ?><![CDATA[ d ]]>e").html,
        "e"
    );
    // A CDATA section is a bogus comment to the first `>`; what follows is
    // read again as markup, never hidden.
    assert_eq!(
        filtered("<svg><![CDATA[ > <b dir=rtl a=1> ]]>").html,
        "<svg> <b dir=\"rtl\"> ]]&gt;"
    );
    // Values longer than the sanitiser accepts are dropped; images may be long.
    let long_style = format!("color:red;{}", " ".repeat(MAX_STYLE_BYTES));
    assert_eq!(
        filtered(&format!("<b style=\"{long_style}\" dir=rtl>")).html,
        "<b dir=\"rtl\">"
    );
    let long_href = format!("https://x.example/{}", "a".repeat(filter::MAX_VALUE_BYTES));
    assert_eq!(filtered(&format!("<a href=\"{long_href}\">")).html, "<a>");
    let long_src = format!("data:image/png;base64,{}", "A".repeat(100_000));
    assert!(filtered(&format!("<img src=\"{long_src}\">"))
        .html
        .contains(&long_src));
    // Raw text: escaped, so it can never become markup, and an unclosed
    // comment inside does not swallow what follows the element.
    assert_eq!(
        filtered("<style><!--</style><b dir=rtl a=1>x</b>").html,
        "<style>&lt;!--</style><b dir=\"rtl\">x</b>"
    );
    assert_eq!(
        filtered("<textarea><b a=1>&amp;</textarea><plaintext><i dir=rtl>").html,
        "<textarea>&lt;b a=1&gt;&amp;</textarea><plaintext>&lt;i dir=rtl&gt;"
    );
    // Self-closing tags keep their slash (it matters in foreign content).
    assert_eq!(
        filtered("<svg><path d=\"x\"/></svg>").html,
        "<svg><path/></svg>"
    );
}

/// Whatever the input, the output of the pre-filter, read by a tokenizer in
/// the data state, has only allowed attribute names and at most
/// `MAX_KEPT_ATTRIBUTES` per tag, and so does every element the tree builder
/// creates from it.
#[test]
fn the_pre_filter_output_never_has_other_attributes() {
    let names = filter_names();
    let pieces = [
        "<",
        ">",
        "</",
        "/>",
        "=",
        "\"",
        "'",
        "`",
        " ",
        "\n",
        "\0",
        "a",
        "b",
        "p",
        "img",
        "image",
        "svg",
        "math",
        "style",
        "script",
        "title",
        "textarea",
        "plaintext",
        "xmp",
        "noscript",
        "iframe",
        "table",
        "td",
        "font",
        "annotation-xml",
        "<!--",
        "-->",
        "--!>",
        "<![CDATA[",
        "]]>",
        "<?",
        "&",
        "&lt;",
        "&quot;",
        "onerror",
        "href",
        "src",
        "dir",
        "rtl",
        "color",
        "x1",
        "x2",
        "x3",
        "encoding",
        "text/html",
    ];
    let mut seed: u64 = 0x2545_F491_4F6C_DD1D;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let strict = bound::Bounds {
        max_element_attributes: filter::MAX_KEPT_ATTRIBUTES,
        ..unbounded()
    };
    for round in 0..2000 {
        let len = 5 + usize::try_from(next() % 80).unwrap();
        let html: String = (0..len)
            .map(|_| pieces[usize::try_from(next()).unwrap() % pieces.len()])
            .collect();
        let out = filtered(&html).html;
        for (tag, attrs) in tags_of(&out) {
            assert!(
                attrs.len() <= filter::MAX_KEPT_ATTRIBUTES,
                "round {round}: {html:?} -> {out:?}: {tag}"
            );
            for (name, _) in attrs {
                assert!(
                    names.contains(name.as_str()),
                    "round {round}: {html:?} -> {out:?}: {tag} {name}"
                );
            }
        }
        assert_ne!(
            bound::run(&out, strict),
            Err(bound::Stop::Attributes),
            "round {round}: {html:?} -> {out:?}"
        );
    }
}

/// A GIF of `bytes` bytes whose only frame's data is in 1-byte sub-blocks
/// that never end: walking it takes a step per two bytes, then fails.
fn endless_gif(bytes: usize) -> Vec<u8> {
    let mut g = b"GIF89a\x01\x00\x01\x00\x00\x00\x00".to_vec();
    g.extend_from_slice(&[0x2C, 0, 0, 0, 0, 1, 0, 1, 0, 0, 2]);
    while g.len() + 2 <= bytes {
        g.extend_from_slice(&[1, 0]);
    }
    g
}

/// A GIF of about `bytes` bytes with its data in 255-byte sub-blocks, as
/// encoders write it.
fn big_gif(bytes: usize) -> Vec<u8> {
    let mut g = b"GIF89a\x01\x00\x01\x00\x00\x00\x00".to_vec();
    g.extend_from_slice(&[0x2C, 0, 0, 0, 0, 1, 0, 1, 0, 0, 2]);
    while g.len() + 256 <= bytes {
        g.push(255);
        g.extend_from_slice(&[0; 255]);
    }
    g.extend_from_slice(&[0, 0x3B]);
    g
}

#[test]
fn image_headers_are_walked_within_a_step_bound_and_without_overflow() {
    use super::image::{fits, pixels, MAX_STEPS};
    // Walking 1-byte sub-blocks stops at the step bound.
    let steps = usize::try_from(MAX_STEPS).unwrap();
    assert!(!fits(&endless_gif(2 * steps + 100)));
    let mut ended = endless_gif(2 * steps - 100);
    ended.extend_from_slice(&[0, 0x3B]);
    assert!(fits(&ended), "just under the bound");
    // A large GIF as encoders write it is fine.
    assert!(fits(&big_gif(2 * 1024 * 1024)));
    // Huge declared sizes with frames: refused, no overflow (a debug build
    // panics on overflow).
    assert!(!fits(&png_header(u32::MAX, u32::MAX, Some(100))));
    assert!(!fits(&png_header(u32::MAX, 2, Some(100))));
    // The pixels counted for the message: the canvas, or all frames.
    assert_eq!(pixels(&png_header(100, 50, None)), Some(5000));
    assert_eq!(pixels(&png_header(100, 50, Some(10))), Some(50_000));
    assert_eq!(pixels(&gif(10, 10, 3)), Some(300));
}

/// Each inline part is judged once, whatever the number of `<img>` that show
/// it; at most `MAX_IMAGE_SOURCES` sources are examined.
#[test]
fn inline_parts_are_judged_once_and_image_sources_are_capped() {
    let refs = |id: &str, n: usize| format!("<img src=\"cid:{id}\">").repeat(n);
    // A 2 MiB GIF that fails only at its end, shown 3000 times.
    let inline = HashMap::from([("slow".to_owned(), endless_gif(2 * 1024 * 1024))]);
    let started = Instant::now();
    let r = sanitize(&refs("slow", 3000), inline, limits()).unwrap();
    assert_eq!(r.images_removed, 3000);
    assert!(
        started.elapsed() < std::time::Duration::from_secs(15),
        "{:?}",
        started.elapsed()
    );
    // An accepted image: only the first `MAX_IMAGE_SOURCES` are examined.
    let inline = HashMap::from([("Logo@Example.org".to_owned(), PNG.to_vec())]);
    let r = sanitize(
        &refs("logo@example.ORG", MAX_IMAGE_SOURCES + 500),
        inline,
        limits(),
    )
    .unwrap();
    assert_eq!(r.html.matches("data:image/png").count(), MAX_IMAGE_SOURCES);
    assert_eq!(r.images_removed, 500);
    // Only the first `MAX_INLINE_PARTS` parts are judged.
    let parts: Vec<(String, Vec<u8>)> = (0..MAX_INLINE_PARTS + 10)
        .map(|i| (format!("p{i}"), PNG.to_vec()))
        .collect();
    let html = format!(
        "{}{}",
        refs("p0", 1),
        refs(&format!("p{}", MAX_INLINE_PARTS + 5), 1)
    );
    let r = sanitize(&html, parts, limits()).unwrap();
    assert_eq!(r.images_removed, 1, "{}", r.html);
    // The first of two parts whose Content-IDs differ only in case wins.
    let parts = vec![
        ("A".to_owned(), PNG.to_vec()),
        ("a".to_owned(), png_header(1, 2, None)),
    ];
    let r = sanitize(&refs("a", 1), parts, limits()).unwrap();
    assert!(
        r.html
            .contains(&base64::engine::general_purpose::STANDARD.encode(PNG)),
        "{}",
        r.html
    );
}

/// All embedded images of a message together declare at most
/// `MAX_MESSAGE_PIXELS`.
#[test]
fn embedded_images_share_a_pixel_total() {
    // 6000 × 6000 = 36 megapixels each: two fit in 100, the third does not.
    let big = png_header(6000, 6000, None);
    let inline = HashMap::from([("big".to_owned(), big.clone())]);
    let r = sanitize(&"<img src=\"cid:big\">".repeat(3), inline, limits()).unwrap();
    assert_eq!(r.html.matches("data:image/png").count(), 2);
    assert_eq!(r.images_removed, 1);
    // `data:` URLs count towards the same total.
    let url = format!(
        "data:image/png;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(&big)
    );
    let r = sanitize(
        &format!("<img src=\"{url}\">").repeat(3),
        HashMap::new(),
        limits(),
    )
    .unwrap();
    assert_eq!(r.html.matches("data:image/png").count(), 2);
    assert_eq!(r.images_removed, 1);
}

/// Once the deadline has passed, the attribute filter keeps nothing and the
/// pass fails as timed out; past its budget of new bytes, as too complex.
#[test]
fn the_attribute_filter_stops_at_the_deadline_and_at_its_byte_budget() {
    let past = Instant::now();
    let context = Context::new(HashMap::new(), HashMap::new(), limits(), past, 100, true);
    assert_eq!(filter_attribute(&context, "p", "dir", "rtl"), None);
    assert_eq!(context.counts().stop, Some(HtmlProblem::TimedOut));
    let later = Instant::now() + std::time::Duration::from_secs(60);
    let context = Context::new(HashMap::new(), HashMap::new(), limits(), later, 0, true);
    let style = "color:red;".repeat(400);
    let mut kept = 0;
    while filter_attribute(&context, "b", "style", &style).is_some() {
        kept += 1;
    }
    assert_eq!(kept, REWRITTEN_ALLOWANCE / sanitize_style(&style).len());
    assert_eq!(context.counts().stop, Some(HtmlProblem::TooComplex));
    // A panic is turned into "not shown".
    assert_eq!(
        guarded(|| panic!("boom")),
        Err::<(), _>(HtmlProblem::Unsafe)
    );
}

#[test]
fn mailto_links_keep_one_plain_address() {
    for (href, kept) in [
        ("mailto:ada@example.org", Some("mailto:ada@example.org")),
        (
            "mailto:Ada.Love+news@mail.example.org?subject=x",
            Some("mailto:Ada.Love+news@mail.example.org"),
        ),
        ("mailto:ada%40example.org", Some("mailto:ada@example.org")),
        (
            "mailto:ada@example.org#frag",
            Some("mailto:ada@example.org"),
        ),
        ("mailto:ada@example.org,bob@example.org", None),
        ("mailto:ada@example.org;bob@example.org", None),
        ("mailto:ada@example.org%2Cbob@example.org", None),
        ("mailto:ada@example.org%3Fbcc=eve@example.org", None),
        ("mailto:ada@example.org%26bcc=eve@example.org", None),
        ("mailto:ada%0D%0Abcc:eve@example.org", None),
        ("mailto:ada%00@example.org", None),
        ("mailto:ada%23@example.org", None),
        ("mailto:%22a%20b%22@example.org", None),
        ("mailto:ada@example..org", None),
        ("mailto:ada@", None),
        ("mailto:@example.org", None),
        ("mailto:ada", None),
        ("mailto:ada@exa%C3%A4mple.org", None),
        ("mailto:ada@example.org%", None),
    ] {
        assert_eq!(safe_link(href).as_deref(), kept, "{href}");
    }
}

#[test]
fn table_spans_are_lowered() {
    let out = sanitize(
        "<table><colgroup span=500><col span=\" 7 \"></colgroup><tr>\
         <td colspan=9999 rowspan=1001>a<td colspan=100 rowspan=1000>b<td colspan=x>c</table>",
        HashMap::new(),
        limits(),
    )
    .unwrap()
    .html;
    assert!(out.contains("<colgroup span=\"100\">"), "{out}");
    assert!(out.contains("<col span=\" 7 \">"), "{out}");
    assert!(
        out.contains("<td colspan=\"100\" rowspan=\"1000\">a"),
        "{out}"
    );
    assert!(
        out.contains("<td colspan=\"100\" rowspan=\"1000\">b"),
        "{out}"
    );
    assert!(out.contains("<td>c"), "{out}");
}

// ------------------------------------------- what `ammonia`'s document does

/// A model of `ammonia`'s `RcDom` (its `rcdom.rs`) for the tests: children in
/// a `Vec` per node, text nodes among them, and the steps it takes over those
/// `Vec`s (walking to find a child, moving the ones after an insertion or a
/// removal, moving children), counted as `RcDom` takes them. Node ids follow
/// the order of creation, as in the bounded run.
struct Model {
    nodes: RefCell<Vec<ModelNode>>,
    steps: std::cell::Cell<usize>,
    texts: std::cell::Cell<usize>,
    errors: std::cell::Cell<usize>,
}

#[derive(Default)]
struct ModelNode {
    parent: Option<usize>,
    children: Vec<Kid>,
    contents: Option<usize>,
}

/// A child in the model: a node, or a text node and its text.
#[derive(PartialEq, Eq)]
enum Kid {
    Node(usize),
    Text(String),
}

/// What `html5ever`'s serialiser scans for `text`: for every `&` or 0xC2
/// byte, the rest of the text up to the next `<` or `>` (exactly as its
/// `write_escaped` calls `memchr3`).
fn serialiser_scan(text: &str) -> u64 {
    let bytes = text.as_bytes();
    let mut total = 0;
    for (i, b) in bytes.iter().enumerate() {
        if *b == b'&' || *b == 0xC2 {
            let rest = &bytes[i + 1..];
            let to = rest
                .iter()
                .position(|c| matches!(c, b'<' | b'>'))
                .unwrap_or(rest.len());
            total += u64::try_from(to).unwrap();
        }
    }
    total
}

#[derive(Clone)]
struct ModelHandle {
    id: usize,
    name: html5ever::QualName,
    integration_point: bool,
}

type Child = html5ever::interface::NodeOrText<ModelHandle>;

impl Model {
    fn new() -> Self {
        Self {
            nodes: RefCell::new(vec![ModelNode::default()]),
            steps: std::cell::Cell::new(0),
            texts: std::cell::Cell::new(0),
            errors: std::cell::Cell::new(0),
        }
    }

    fn add(&self) -> usize {
        let mut nodes = self.nodes.borrow_mut();
        nodes.push(ModelNode::default());
        nodes.len() - 1
    }

    fn handle(id: usize) -> ModelHandle {
        ModelHandle {
            id,
            name: html5ever::QualName::new(None, html5ever::ns!(), html5ever::local_name!("")),
            integration_point: false,
        }
    }

    fn step(&self, n: usize) {
        self.steps.set(self.steps.get() + n);
    }

    /// `get_parent_and_index`: walks the parent's children up to `id`.
    fn index(&self, id: usize) -> Option<(usize, usize)> {
        let nodes = self.nodes.borrow();
        let parent = nodes[id].parent?;
        let i = nodes[parent]
            .children
            .iter()
            .position(|c| *c == Kid::Node(id))
            .unwrap();
        self.step(i + 1);
        Some((parent, i))
    }

    /// `remove_from_parent`.
    fn remove(&self, id: usize) {
        if let Some((parent, i)) = self.index(id) {
            let mut nodes = self.nodes.borrow_mut();
            let len = nodes[parent].children.len();
            self.step(len - i - 1);
            nodes[parent].children.remove(i);
            nodes[id].parent = None;
        }
    }
}

impl html5ever::interface::TreeSink for Model {
    type Handle = ModelHandle;
    type Output = ();
    type ElemName<'a> = html5ever::ExpandedName<'a>;

    fn finish(self) {}

    fn parse_error(&self, _msg: std::borrow::Cow<'static, str>) {
        self.errors.set(self.errors.get() + 1);
    }

    fn get_document(&self) -> ModelHandle {
        Self::handle(0)
    }

    fn elem_name<'a>(&'a self, target: &'a ModelHandle) -> html5ever::ExpandedName<'a> {
        target.name.expanded()
    }

    fn create_element(
        &self,
        name: html5ever::QualName,
        _attrs: Vec<html5ever::Attribute>,
        flags: html5ever::interface::ElementFlags,
    ) -> ModelHandle {
        let id = self.add();
        if flags.template {
            let contents = self.add();
            self.nodes.borrow_mut()[id].contents = Some(contents);
        }
        ModelHandle {
            id,
            name,
            integration_point: flags.mathml_annotation_xml_integration_point,
        }
    }

    fn create_comment(&self, _text: StrTendril) -> ModelHandle {
        Self::handle(self.add())
    }

    fn create_pi(&self, _target: StrTendril, _data: StrTendril) -> ModelHandle {
        Self::handle(self.add())
    }

    fn append(&self, parent: &ModelHandle, child: Child) {
        let mut nodes = self.nodes.borrow_mut();
        match child {
            Child::AppendText(text) => {
                if let Some(Kid::Text(last)) = nodes[parent.id].children.last_mut() {
                    last.push_str(&text);
                } else {
                    nodes[parent.id].children.push(Kid::Text(text.to_string()));
                    self.texts.set(self.texts.get() + 1);
                }
            }
            Child::AppendNode(node) => {
                assert!(nodes[node.id].parent.is_none());
                nodes[node.id].parent = Some(parent.id);
                nodes[parent.id].children.push(Kid::Node(node.id));
            }
        }
    }

    fn append_based_on_parent_node(
        &self,
        element: &ModelHandle,
        prev_element: &ModelHandle,
        child: Child,
    ) {
        let has_parent = self.nodes.borrow()[element.id].parent.is_some();
        if has_parent {
            self.append_before_sibling(element, child);
        } else {
            self.append(prev_element, child);
        }
    }

    fn append_doctype_to_document(&self, _: StrTendril, _: StrTendril, _: StrTendril) {}

    fn get_template_contents(&self, target: &ModelHandle) -> ModelHandle {
        Self::handle(self.nodes.borrow()[target.id].contents.unwrap())
    }

    fn same_node(&self, x: &ModelHandle, y: &ModelHandle) -> bool {
        x.id == y.id
    }

    fn set_quirks_mode(&self, _mode: html5ever::interface::QuirksMode) {}

    fn append_before_sibling(&self, sibling: &ModelHandle, child: Child) {
        let (parent, i) = self.index(sibling.id).unwrap();
        let entry = match child {
            Child::AppendText(text) => {
                if i > 0 {
                    if let Kid::Text(prev) = &mut self.nodes.borrow_mut()[parent].children[i - 1] {
                        prev.push_str(&text);
                        return;
                    }
                }
                self.texts.set(self.texts.get() + 1);
                Kid::Text(text.to_string())
            }
            Child::AppendNode(node) => {
                self.remove(node.id);
                Kid::Node(node.id)
            }
        };
        let mut nodes = self.nodes.borrow_mut();
        let len = nodes[parent].children.len();
        self.step(len - i);
        if let Kid::Node(id) = entry {
            nodes[id].parent = Some(parent);
        }
        nodes[parent].children.insert(i, entry);
    }

    fn add_attrs_if_missing(&self, _target: &ModelHandle, _attrs: Vec<html5ever::Attribute>) {}

    fn remove_from_parent(&self, target: &ModelHandle) {
        self.remove(target.id);
    }

    fn reparent_children(&self, node: &ModelHandle, new_parent: &ModelHandle) {
        let mut nodes = self.nodes.borrow_mut();
        let moved = std::mem::take(&mut nodes[node.id].children);
        self.step(moved.len());
        for kid in &moved {
            if let Kid::Node(id) = kid {
                nodes[*id].parent = Some(new_parent.id);
            }
        }
        nodes[new_parent.id].children.extend(moved);
    }

    fn is_mathml_annotation_xml_integration_point(&self, handle: &ModelHandle) -> bool {
        handle.integration_point
    }
}

/// What the model saw for `html`, parsed all at once as `ammonia` parses.
struct Modelled {
    children: Vec<u32>,
    steps: usize,
    texts: usize,
    errors: usize,
    /// What the serialiser scans for all text nodes.
    escape_scan: u64,
}

fn modelled(html: &str) -> Modelled {
    let mut parser = html5ever::parse_fragment(
        Model::new(),
        html5ever::ParseOpts::default(),
        html5ever::QualName::new(None, html5ever::ns!(html), html5ever::local_name!("div")),
        vec![],
        false,
    );
    html5ever::tendril::TendrilSink::process(&mut parser, StrTendril::from(html));
    parser.tokenizer.end();
    let model = &parser.tokenizer.sink.sink;
    let children = model
        .nodes
        .borrow()
        .iter()
        .map(|n| u32::try_from(n.children.len()).unwrap())
        .collect();
    let escape_scan = model
        .nodes
        .borrow()
        .iter()
        .flat_map(|n| n.children.iter())
        .map(|kid| match kid {
            Kid::Text(text) => serialiser_scan(text),
            Kid::Node(_) => 0,
        })
        .sum();
    Modelled {
        children,
        steps: model.steps.get(),
        texts: model.texts.get(),
        errors: model.errors.get(),
        escape_scan,
    }
}

/// `<p>` × `p` (siblings), a table, `unit` × `n` misplaced in the table, `x`.
/// Each unit is foster-parented: put before the table, found by walking the
/// root's children from the front.
fn foster(p: usize, n: usize, unit: &str) -> String {
    format!("{}<table>{}x", "<p>".repeat(p), unit.repeat(n))
}

/// Shapes that move nodes and text, and random tag soup.
fn model_inputs() -> Vec<String> {
    let mut inputs: Vec<String> = [
        "a<b>b</b>c<i>d",
        "<table>a<tr>b<td>c</td>d</tr>e</table>f",
        "<b><div><i><u>x</b>y</u></i></div>",
        "<a><p><a>x</a></p></a><table><b>y<tr><td>z</table>",
        "<template><div>x<div>y</div>z</div></template><div>y</div>",
        "<table><b><tr><td>a</td></tr>b</b><i>c</table>",
        "<b>x<br>y<br><div>z</b>w",
        "<b><div>a<br>b<br>c</b>d",
        "<table><colgroup>\0<col></table>",
        "<p>a\0b<table>\0c</table>",
        "<select><option>a<option>b</select>",
        "<table><caption>a<table>b</table>c</caption></table>",
    ]
    .iter()
    .map(|s| (*s).to_owned())
    .collect();
    inputs.push(foster(50, 50, "\n"));
    inputs.push(foster(50, 50, "&amp;"));
    inputs.push(foster(50, 50, "<br>"));
    inputs.push(foster(50, 50, "a<br>"));
    inputs.push(format!("<b>{}<div>x</b>", "<br>".repeat(50)));
    inputs.push(format!("<b><div>{}</b>", "a<br>".repeat(50)));
    let pieces = [
        "<",
        ">",
        "</",
        "/>",
        "x",
        " ",
        "\n",
        "\0",
        "&amp;",
        "<b>",
        "</b>",
        "<i>",
        "</i>",
        "<a>",
        "</a>",
        "<p>",
        "</p>",
        "<div>",
        "</div>",
        "<table>",
        "</table>",
        "<tr>",
        "<td>",
        "</td>",
        "<caption>",
        "<colgroup>",
        "<col>",
        "<template>",
        "</template>",
        "<select>",
        "<option>",
        "<svg>",
        "<math>",
        "<br>",
        "<!--",
        "-->",
        "<html a=1>",
        "<body b=2>",
        "<li>",
        "<ul>",
        "<pre>",
        "<frameset>",
        "&nbsp;",
        "\u{a0}",
        "&lt;",
        "&gt;",
        "a&b",
    ];
    let mut seed: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    for _ in 0..1500 {
        let len = 5 + usize::try_from(next() % 120).unwrap();
        inputs.push(
            (0..len)
                .map(|_| pieces[usize::try_from(next()).unwrap() % pieces.len()])
                .collect(),
        );
    }
    inputs
}

/// The bounded run keeps the children `ammonia`'s document has (text nodes
/// included) exactly, the same text nodes, at least its steps and parse
/// errors, and at least the serialiser's scans (exactly without attributes),
/// on the shapes that move nodes and on random tag soup.
#[test]
fn the_bounded_run_models_ammonias_document() {
    for html in &model_inputs() {
        let (shape, children) = bound::run_children(html, unbounded());
        let shape = shape.unwrap();
        let model = modelled(html);
        assert_eq!(children, model.children, "{html:?}");
        assert_eq!(shape.text_nodes, model.texts, "{html:?}");
        assert!(
            shape.steps >= model.steps,
            "{html:?}: {shape:?}, {}",
            model.steps
        );
        assert!(
            shape.errors >= model.errors,
            "{html:?}: {shape:?}, {}",
            model.errors
        );
        assert!(
            shape.escape_scan >= model.escape_scan,
            "{html:?}: {shape:?}, {}",
            model.escape_scan
        );
        if !html.contains('=') {
            // Without attributes, exactly the text nodes' scans.
            assert_eq!(shape.escape_scan, model.escape_scan, "{html:?}");
        }
    }
}

/// Foster parenting walks the table's parent's children for every misplaced
/// token (`ammonia`'s document finds the table from the front): text one
/// token per line feed or character reference, or elements. Charged as steps
/// and stopped at the budget.
#[test]
fn foster_parenting_is_charged_and_stopped() {
    let (p, n) = (1000, 1000);
    for unit in ["\n", "&amp;", "<br>"] {
        let shape = run_shape(&foster(p, n, unit)).unwrap();
        // Each walks past the thousand paragraphs (and moves what follows).
        assert!(shape.steps >= p * n, "{unit:?}: {shape:?}");
        assert!(shape.steps < 3 * p * n, "{unit:?}: {shape:?}");
        assert_eq!(
            bound::run(
                &foster(p, n, unit),
                bound::Bounds {
                    max_steps: p * n / 2,
                    ..unbounded()
                }
            ),
            Err(bound::Stop::Steps),
            "{unit:?}"
        );
    }
    // Text first in the table and then line feeds: read all at once, as
    // `ammonia` reads, the tokenizer makes them one token, a single walk. Fed
    // in chunks, a chunk that starts with a line feed makes one token per line
    // feed again, so the bounded run counts more than `ammonia` does, never
    // less.
    let html = format!("{}<table>x{}", "<p>".repeat(p), "\n".repeat(n));
    assert!(modelled(&html).steps < 4 * p);
    assert!(run_shape(&html).unwrap().steps >= modelled(&html).steps);
    // The adoption agency algorithm removes the `div` from a `b` with a
    // thousand children, and moves a thousand children.
    let shape = run_shape(&format!("<b>{}<div>x</b>", "<br>".repeat(n))).unwrap();
    assert!(shape.steps >= n, "{shape:?}");
    let shape = run_shape(&format!("<b><div>{}</b>", "<br>".repeat(n))).unwrap();
    assert!(shape.steps >= n, "{shape:?}");
    // Through the sanitiser with the default limits: ten thousand of each
    // (50 KB) would be a hundred million steps; refused at the budget, fast.
    // (The full 2 MiB, 1.8 million line feeds past 100 000 paragraphs, measured
    // at small scale: about 47 s of uninterruptible work in `ammonia`.)
    let started = Instant::now();
    assert_eq!(
        sanitize(&foster(10_000, 10_000, "\n"), HashMap::new(), limits()),
        Err(HtmlProblem::TooComplex)
    );
    assert!(
        started.elapsed() < std::time::Duration::from_secs(10),
        "{:?}",
        started.elapsed()
    );
    // Ordinary mail with stray text between table rows is far within.
    let mail = format!(
        "{}<table><tr><td>a</td></tr>&nbsp;<tr><td>b</td></tr> x </table>",
        "<p>para</p>".repeat(200)
    )
    .repeat(20);
    let shape = run_shape(&mail).unwrap();
    assert!(shape.steps < limits().max_tree_steps / 100, "{shape:?}");
    assert!(sanitize(&mail, HashMap::new(), limits()).is_ok());
}

/// `ammonia`'s document keeps every parse error: counted, and stopped at the
/// budget. `<table><b>` and then line feeds is one error per byte.
#[test]
fn parse_errors_are_counted_and_stopped() {
    let html = format!("<table><b>{}", "\n".repeat(1000));
    let shape = run_shape(&html).unwrap();
    assert!(shape.errors >= 1000, "{shape:?}");
    assert!(shape.errors >= modelled(&html).errors);
    assert_eq!(
        bound::run(
            &html,
            bound::Bounds {
                max_errors: 500,
                ..unbounded()
            }
        ),
        Err(bound::Stop::Errors)
    );
    // Through the sanitiser: 200 000 errors are over the default budget.
    let html = format!("<table><b>{}", "\n".repeat(200_000));
    assert_eq!(
        sanitize(&html, HashMap::new(), limits()),
        Err(HtmlProblem::TooComplex)
    );
}

/// U+0000 is dropped by the pre-filter: it changes nothing shown, and each one
/// was one or two parse errors kept by `ammonia`'s document (2 MiB of them
/// kept 154 MiB).
#[test]
fn nul_characters_are_dropped_before_parsing() {
    assert_eq!(
        filtered("a\0b<p dir=rtl>\0</p>").html,
        "ab<p dir=\"rtl\"></p>"
    );
    // Never joined into markup: the text around it is escaped.
    assert_eq!(filtered("&\0lt;<\0b>").html, "&amp;lt;&lt;b&gt;");
    // Elsewhere the tokenizer has already made it U+FFFD.
    assert_eq!(
        filtered("<p dir=\"r\0\">x</p><textarea>\0</textarea>").html,
        "<p dir=\"r\u{FFFD}\">x</p><textarea>\u{FFFD}</textarea>"
    );
    let nuls = "\0".repeat(10_000);
    assert_eq!(filtered(&nuls).html, "");
    assert_eq!(run_shape(&filtered(&nuls).html).unwrap().errors, 0);
    assert_eq!(
        sanitize(&format!("<p>a{nuls}b</p>"), HashMap::new(), limits()).map(|s| s.html),
        Ok("<p>ab</p>".to_owned())
    );
}

/// Tags whose names have characters outside `a-z 0-9 : _ -` are dropped by the
/// pre-filter (their content stays), and so is `selectedcontent`, whose
/// ancestors `ammonia` walks one by one.
#[test]
fn odd_tag_names_and_selectedcontent_are_dropped_before_parsing() {
    for (html, out) in [
        ("<a<b dir=rtl>x</a<b>", "x"),
        ("<x\"y>x</x\"y>", "x"),
        ("<x=y>x", "x"),
        ("<caf\u{e9}>x</caf\u{e9}>", "x"),
        ("<b\u{0}>x", "x"),
        ("<selectedcontent>x</selectedcontent>", "x"),
        ("<DIV Dir=RTL>x</DIV>", "<div dir=\"RTL\">x</div>"),
        ("<my-el:x_1>x</my-el:x_1>", "<my-el:x_1>x</my-el:x_1>"),
        ("<h1>x</h1>", "<h1>x</h1>"),
    ] {
        assert_eq!(filtered(html).html, out, "{html:?}");
    }
    // Every `<` in the output begins a tag with a plain name.
    let out = filtered("<a<script>alert(1)</a<script><svg:x-y_1/>");
    for (i, _) in out.html.match_indices('<') {
        let rest = &out.html[i + 1..];
        let rest = rest.strip_prefix('/').unwrap_or(rest);
        let name: String = rest
            .chars()
            .take_while(|c| !matches!(c, ' ' | '/' | '>'))
            .collect();
        assert!(
            !name.is_empty()
                && name
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b":_-".contains(&b)),
            "{out:?}"
        );
    }
    // Shown as the text it held.
    assert_eq!(
        sanitize(
            "<div><selectedcontent>a</selectedcontent><x!y>b</x!y></div>",
            HashMap::new(),
            limits()
        )
        .map(|s| s.html),
        Ok("<div>ab</div>".to_owned())
    );
}

/// The bounded run parses as `ammonia` does, with scripting on (the default
/// options of both): `noscript` is raw text, not markup.
#[test]
fn both_parsers_run_with_scripting_on() {
    assert!(
        html5ever::ParseOpts::default()
            .tree_builder
            .scripting_enabled
    );
    // The context element, the root and the `noscript`; its content is text.
    assert_eq!(run_shape("<noscript><b><i><u>x").unwrap().nodes, 3);
    assert_eq!(
        modelled("<noscript><b><i><u>x").children.len(),
        // The document and the same three.
        4
    );
}

/// Sloppy mail that leaves a `font` open recreates it, with its attributes,
/// in every later paragraph: more attribute bytes than twice the input, within
/// the fixed allowance on top.
#[test]
fn a_font_left_open_is_recreated_within_the_allowance() {
    let html = format!(
        "<p><font face=\"Arial, Helvetica, sans-serif\" size=\"2\" color=\"#333333\">a</p>{}",
        "<p>short line</p>".repeat(2000)
    );
    let shape = run_shape(&html).unwrap();
    assert!(shape.attribute_bytes > 2 * html.len(), "{shape:?}");
    assert!(shape.attribute_bytes < 2 * html.len() + ATTRIBUTE_BYTES_ALLOWANCE);
    let out = sanitize(&html, HashMap::new(), limits()).unwrap().html;
    assert_eq!(out.matches("<font").count(), 2001);
}

/// `html5ever`'s serialiser looks for the next `<` or `>` in the rest of a
/// text node for every `&` or 0xC2 byte (U+00A0…) in it: quadratic in a long
/// text of them. Charged exactly, and stopped at the budget.
#[test]
fn the_serialisers_escape_scans_are_charged_and_stopped() {
    let html = format!("<p>{}</p>", "&amp;".repeat(1000));
    let shape = run_shape(&html).unwrap();
    // 1000 `&`, each scanning the rest of the text.
    assert_eq!(shape.escape_scan, 999 * 1000 / 2);
    assert_eq!(shape.escape_scan, modelled(&html).escape_scan);
    // A `<` settles the ones before it.
    let html = format!("<p>{}</p>", "&amp;&lt;".repeat(1000));
    assert_eq!(run_shape(&html).unwrap().escape_scan, 0);
    let html = format!("<p>{}</p>", "\u{a0}".repeat(1000));
    assert_eq!(
        run_shape(&html).unwrap().escape_scan,
        modelled(&html).escape_scan
    );
    assert_eq!(
        bound::run(
            &html,
            bound::Bounds {
                max_escape_scan: 1000,
                ..unbounded()
            }
        ),
        Err(bound::Stop::Escapes)
    );
    // Through the sanitiser: 150 000 `&` (150 KB) would scan 1.1 * 10^10 bytes
    // per pass, over the budget (2 MiB of them: about 50 s per pass that cannot
    // be interrupted); refused.
    let started = Instant::now();
    assert_eq!(
        sanitize(&"&".repeat(150_000), HashMap::new(), limits()),
        Err(HtmlProblem::TooComplex)
    );
    assert!(
        started.elapsed() < std::time::Duration::from_secs(10),
        "{:?}",
        started.elapsed()
    );
    // A 100 KB paragraph of `&nbsp;` is far within.
    let html = format!("<p>{}</p>", "&nbsp;".repeat(17_000));
    let shape = run_shape(&html).unwrap();
    assert!(shape.escape_scan < MAX_ESCAPE_SCAN / 10, "{shape:?}");
    assert!(sanitize(&html, HashMap::new(), limits()).is_ok());
}
