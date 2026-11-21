//! Making a message's HTML safe to show: an allow-list sanitiser built on
//! `ammonia` (which parses with `html5ever`, a spec-compliant HTML5 parser, and
//! serialises from the parsed tree).
//!
//! The output is an HTML fragment for the `<body>` of a document that the server
//! serves to a sandboxed frame with a strict content policy (see
//! `docs/development.md`, "HTML Mail"). The sanitiser is the first line of
//! defence; the frame and its policy are the second. Neither relies on the
//! other.
//!
//! # What survives
//!
//! - **Elements**: text structure, lists, tables, basic inline formatting, `a`
//!   and `img` ([`TAGS`]): no raw-text or RCDATA element, no foreign (SVG,
//!   `MathML`) or template element. Everything else is either unwrapped (its
//!   text kept, for example `form`, `html`, `body`, `center`… not in the list)
//!   or removed with all its content ([`REMOVED_WITH_CONTENT`]: `script`,
//!   `style`, `iframe`, `object`, `embed`, `svg`, `math`, `template`,
//!   `noscript`, form controls, `title`, `base`, `meta`, `link`…). Comments
//!   and doctypes are removed.
//! - **Attributes**: a short list per element ([`tag_attributes`]) whose values
//!   are checked ([`check_attribute`]): numbers are numbers, colours are colours,
//!   alignment is one of its keywords. No event handlers, `id`, `name`, `class`,
//!   `srcset`, `srcdoc`, `ping`, `formaction`, `background`, `xlink:href`, and
//!   no `title` on any element (a tooltip on an element inside or around a
//!   link would show over the link and could pretend to be its destination).
//! - **Links** (`a href`): only `http:`, `https:` and `mailto:` after parsing
//!   with the WHATWG URL parser (which also strips the tab, newline and control
//!   characters browsers ignore, so `java\tscript:` is `javascript:` and is
//!   refused); `http(s)` links need a host and may not carry a user name or
//!   password (`https://bank.example@evil.example`); `mailto:` links keep their
//!   addresses only (no `?subject=`, `body=`, `cc=`, `bcc=`). The href is
//!   replaced by the parser's serialisation (host in Punycode), and dropped
//!   when longer than [`MAX_HREF_BYTES`]. Every link gets `target="_blank"`
//!   and `rel="noopener noreferrer nofollow"`.
//! - **Images** (`img src`): `cid:` references to raster image parts of the
//!   message, and `data:` URLs, become `data:image/…;base64,…` URLs when the
//!   bytes are PNG, JPEG, GIF or WebP by their signature (never SVG; the type
//!   the sender declared is ignored), their header declares a size within
//!   [`image::MAX_PIXELS`] and [`image::MAX_SIDE`] (and an animation at most
//!   [`image::MAX_FRAMES`] frames; animated WebP is refused), within
//!   [`HtmlLimits::max_image_bytes`] each and [`HtmlLimits::max_images_total`]
//!   together. Remote images (an absolute URL with a host, such as `https:`,
//!   or a protocol-relative `//host/…`) lose their `src` and are counted
//!   ([`SafeHtml::remote_images_blocked`]); anything else loses its `src` and
//!   is counted as removed. An image without `src` shows its `alt` text.
//! - **Inline styles**: parsed with `cssparser` and kept only for an allow-list
//!   of properties with checked values ([`sanitize_style`]). `<style>` elements
//!   are removed.
//!
//! # Limits
//!
//! HTML larger than [`HtmlLimits::max_html_bytes`] is not processed. Before
//! each `ammonia` pass, the same tree builder runs on the same input into a
//! counting sink ([`bound`]) that stops at twice the element and depth limits
//! or at the deadline, so no input makes the real pass build more than that.
//! The sanitised result must have at most [`HtmlLimits::max_elements`]
//! elements and [`HtmlLimits::max_depth`] levels of nesting (counted on the
//! serialised output, which closes every element).
//!
//! The result is sanitised again until it no longer changes (at most
//! [`MAX_PASSES`] passes; one that keeps changing is refused). That makes the
//! output canonical; it is not what keeps it safe. Safety comes from the
//! output's shape: every element on the list, attributes allow-listed and
//! value-checked, text and attribute values escaped by the serialiser.

use std::borrow::Cow;
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use base64::Engine as _;
use cssparser::{Delimiter, ParseError, Parser, Token};
use html5ever::tendril::StrTendril;
use html5ever::tokenizer::{
    BufferQueue, TagKind, Token as HtmlToken, TokenSink, TokenSinkResult, Tokenizer, TokenizerOpts,
};

// `clean` turns a panic inside `ammonia` into "not shown" with
// `catch_unwind`, which does nothing when panics abort the process. Refuse to
// build that way rather than lose the guard silently.
#[cfg(panic = "abort")]
compile_error!(
    "wemailit-core relies on unwinding panics (html.rs `clean`); do not set panic = \"abort\""
);

/// Elements kept (their allowed attributes are in [`tag_attributes`]).
pub(crate) const TAGS: &[&str] = &[
    "a",
    "abbr",
    "address",
    "article",
    "aside",
    "b",
    "bdi",
    "big",
    "blockquote",
    "br",
    "caption",
    "center",
    "cite",
    "code",
    "col",
    "colgroup",
    "dd",
    "del",
    "dfn",
    "div",
    "dl",
    "dt",
    "em",
    "figcaption",
    "figure",
    "font",
    "footer",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "header",
    "hr",
    "i",
    "img",
    "ins",
    "kbd",
    "li",
    "mark",
    "ol",
    "p",
    "pre",
    "q",
    "s",
    "samp",
    "section",
    "small",
    "span",
    "strike",
    "strong",
    "sub",
    "sup",
    "table",
    "tbody",
    "td",
    "tfoot",
    "th",
    "thead",
    "tr",
    "tt",
    "u",
    "ul",
    "var",
    "wbr",
];

/// Elements removed together with everything inside them. Any other element
/// that is not in [`TAGS`] is unwrapped: removed, its children kept.
pub(crate) const REMOVED_WITH_CONTENT: &[&str] = &[
    "applet",
    "audio",
    "base",
    "button",
    "canvas",
    "datalist",
    "dialog",
    "embed",
    "frame",
    "frameset",
    "head",
    "iframe",
    "input",
    "link",
    "map",
    "math",
    "meta",
    "noembed",
    "noframes",
    "noscript",
    "object",
    "optgroup",
    "option",
    "output",
    "param",
    "picture",
    "plaintext",
    "portal",
    "script",
    "select",
    "slot",
    "source",
    "style",
    "svg",
    "template",
    "textarea",
    "title",
    "track",
    "video",
    "xmp",
];

/// Attributes every kept element may have (values checked by [`check_attribute`]).
const GENERIC_ATTRIBUTES: &[&str] = &["align", "dir", "lang", "style", "valign"];

/// Attributes per element, on top of [`GENERIC_ATTRIBUTES`].
fn tag_attributes() -> HashMap<&'static str, HashSet<&'static str>> {
    let cell: &[&str] = &[
        "abbr", "bgcolor", "colspan", "height", "nowrap", "rowspan", "scope", "width",
    ];
    let row: &[&str] = &["bgcolor"];
    [
        ("a", &["href"][..]),
        ("img", &["alt", "border", "height", "src", "width"][..]),
        (
            "table",
            &[
                "bgcolor",
                "border",
                "cellpadding",
                "cellspacing",
                "height",
                "summary",
                "width",
            ][..],
        ),
        ("td", cell),
        ("th", cell),
        ("tr", row),
        ("tbody", row),
        ("thead", row),
        ("tfoot", row),
        ("col", &["span", "width"][..]),
        ("colgroup", &["span", "width"][..]),
        ("font", &["color", "face", "size"][..]),
        ("ol", &["reversed", "start", "type"][..]),
        ("ul", &["type"][..]),
        ("li", &["type", "value"][..]),
        ("hr", &["noshade", "size", "width"][..]),
    ]
    .into_iter()
    .map(|(tag, attrs)| (tag, attrs.iter().copied().collect()))
    .collect()
}

/// The `rel` of every link.
pub(crate) const LINK_REL: &str = "noopener noreferrer nofollow";

/// Limits of [`sanitize`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
// The `max_` prefix says what each one is.
#[allow(clippy::struct_field_names)]
pub(crate) struct HtmlLimits {
    /// Largest HTML processed, in bytes (UTF-8).
    pub max_html_bytes: usize,
    /// Most elements in the result.
    pub max_elements: usize,
    /// Deepest nesting of elements in the result.
    pub max_depth: usize,
    /// Largest image embedded (decoded bytes).
    pub max_image_bytes: usize,
    /// Most image bytes embedded in one message, all images together (decoded).
    pub max_images_total: usize,
}

/// Why a message's HTML is not shown (the plain text is shown instead).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HtmlProblem {
    /// The HTML is larger than the limit.
    TooLarge,
    /// The result has too many elements or is nested too deeply.
    TooComplex,
    /// Sanitising took longer than its time budget.
    TimedOut,
    /// The result is not stable when sanitised again (or the sanitiser failed).
    Unsafe,
}

/// Sanitised HTML (a `<body>` fragment) and what was removed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SafeHtml {
    /// The fragment. Safe to put in a document's body; shown only inside the
    /// sandboxed frame.
    pub html: String,
    /// Remote images whose address was removed (not loaded).
    pub remote_images_blocked: u32,
    /// Other images whose address was removed: `cid:` references to parts that
    /// are missing or not PNG/JPEG/GIF/WebP, `data:` URLs that are not, images
    /// over the size limits, and any other scheme.
    pub images_removed: u32,
}

/// What happened to images while sanitising.
#[derive(Debug, Default)]
struct Counts {
    remote_blocked: u32,
    removed: u32,
    /// Decoded image bytes embedded so far.
    embedded_bytes: usize,
}

/// What the attribute filter needs: the message's inline image parts and the
/// running counts.
struct Context {
    /// Content-ID (without `<>`) to decoded bytes.
    inline: HashMap<String, Vec<u8>>,
    limits: HtmlLimits,
    counts: Mutex<Counts>,
}

/// Sanitises `html`, embedding the `inline` image parts (Content-ID without
/// angle brackets → decoded bytes) that `cid:` URLs refer to. Gives up with
/// [`HtmlProblem::TimedOut`] once `deadline` has passed (checked while the
/// tree builder runs and between passes).
///
/// # Errors
///
/// The [`HtmlProblem`] that keeps it from being shown.
pub(crate) fn sanitize(
    html: &str,
    inline: HashMap<String, Vec<u8>>,
    limits: HtmlLimits,
    deadline: Instant,
) -> Result<SafeHtml, HtmlProblem> {
    if html.len() > limits.max_html_bytes {
        return Err(HtmlProblem::TooLarge);
    }
    let context = Arc::new(Context {
        inline,
        limits,
        counts: Mutex::new(Counts::default()),
    });
    let mut current = clean(html, context.clone(), deadline)?;
    // Later passes see images that are already `data:` URLs (or gone), so they
    // need no inline parts, and their bytes were counted once already.
    let again = || {
        Arc::new(Context {
            inline: HashMap::new(),
            limits: HtmlLimits {
                max_images_total: usize::MAX,
                ..limits
            },
            counts: Mutex::new(Counts::default()),
        })
    };
    // Sanitise the result again until it no longer changes. The second pass
    // usually gives the canonical form (when the first removes an attribute,
    // `ammonia` may leave the others in another order); a few inputs take
    // longer, such as `<pre>` followed by several line feeds (the parser drops
    // one leading line feed per pass and the serialiser does not add it back).
    // Output that has not settled after `MAX_PASSES` is refused.
    let mut passes = 1;
    loop {
        let next = clean(&current, again(), deadline)?;
        passes += 1;
        if next == current {
            break;
        }
        if passes >= MAX_PASSES {
            tracing::warn!("sanitised HTML did not settle when sanitised again; showing text");
            return Err(HtmlProblem::Unsafe);
        }
        current = next;
    }
    let (elements, depth) = measure(&current);
    if elements > limits.max_elements || depth > limits.max_depth {
        return Err(HtmlProblem::TooComplex);
    }
    let counts = context
        .counts
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    Ok(SafeHtml {
        html: current,
        remote_images_blocked: counts.remote_blocked,
        images_removed: counts.removed,
    })
}

/// Most `ammonia` passes over one message (see [`sanitize`]).
const MAX_PASSES: usize = 5;

/// URL schemes `ammonia` passes on to the attribute filter. It drops a URL
/// attribute with any other scheme before the filter runs, which would leave
/// the image uncounted; the filter itself keeps only `http`, `https` and
/// `mailto` links and `cid` and `data` images, and counts the rest.
const SCHEMES_TO_FILTER: &[&str] = &[
    "http",
    "https",
    "mailto",
    "cid",
    "data",
    "ftp",
    "ftps",
    "sftp",
    "file",
    "ws",
    "wss",
    "javascript",
    "vbscript",
    "about",
    "blob",
    "filesystem",
    "tel",
    "sms",
    "news",
    "nntp",
    "gopher",
    "irc",
    "ircs",
    "ldap",
    "smb",
    "ssh",
    "telnet",
    "webcal",
    "chrome",
    "resource",
    "intent",
    "market",
    "itms",
    "x-apple-data-detectors",
    "ms-settings",
    "jar",
    "view-source",
];

/// One `ammonia` pass with the allow-list, after the tree builder has been run
/// within bounds on the same input ([`bound`]): twice the result's limits, as
/// elements that are removed count there too.
fn clean(html: &str, context: Arc<Context>, deadline: Instant) -> Result<String, HtmlProblem> {
    let limits = context.limits;
    bound::run(
        html,
        bound::Bounds {
            max_nodes: limits.max_elements.saturating_mul(2),
            max_depth: limits.max_depth.saturating_mul(2),
            deadline,
        },
    )
    .map_err(|stop| match stop {
        bound::Stop::Deadline => HtmlProblem::TimedOut,
        bound::Stop::Nodes | bound::Stop::Depth | bound::Stop::Work => HtmlProblem::TooComplex,
    })?;
    if Instant::now() >= deadline {
        return Err(HtmlProblem::TimedOut);
    }
    let tags: HashSet<&str> = TAGS.iter().copied().collect();
    let removed: HashSet<&str> = REMOVED_WITH_CONTENT.iter().copied().collect();
    let generic: HashSet<&str> = GENERIC_ATTRIBUTES.iter().copied().collect();
    let schemes: HashSet<&str> = SCHEMES_TO_FILTER.iter().copied().collect();
    let mut builder = ammonia::Builder::empty();
    builder
        .tags(tags)
        .clean_content_tags(removed)
        .generic_attributes(generic)
        .tag_attributes(tag_attributes())
        .url_schemes(schemes)
        // Relative and protocol-relative (`//host`) URLs reach the attribute
        // filter too, which drops them (links) or counts them (images).
        .url_relative(ammonia::UrlRelative::PassThrough)
        .link_rel(Some(LINK_REL))
        .set_tag_attribute_value("a", "target", "_blank")
        .strip_comments(true)
        .attribute_filter(move |element, attribute, value| {
            filter_attribute(&context, element, attribute, value)
        });
    // `ammonia` panics only on an inconsistent configuration (which every test
    // run would show); a panic is still turned into "not shown", never into
    // unsanitised output. (Panics unwind in every profile of this workspace;
    // see the `compile_error!` on `panic = "abort"` above.)
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        builder.clean(html).to_string()
    }))
    .map_err(|_| HtmlProblem::Unsafe)
}

/// The attribute filter: returns the value to keep (possibly rewritten), or
/// `None` to drop the attribute.
fn filter_attribute<'u>(
    context: &Context,
    element: &str,
    attribute: &str,
    value: &'u str,
) -> Option<Cow<'u, str>> {
    match (element, attribute) {
        ("a", "href") => safe_link(value).map(Cow::Owned),
        // Set by the builder on every link before this filter runs; only those
        // exact values pass (the sender's own `target` and `rel` were already
        // dropped as not allowed).
        ("a", "target") => (value == "_blank").then_some(Cow::Borrowed(value)),
        ("a", "rel") => (value == LINK_REL).then_some(Cow::Borrowed(value)),
        ("img", "src") => image_source(context, value).map(Cow::Owned),
        (_, "style") => {
            let style = sanitize_style(value);
            (!style.is_empty()).then_some(Cow::Owned(style))
        }
        _ => check_attribute(attribute, value).then_some(Cow::Borrowed(value)),
    }
}

/// Longest free-text attribute value kept (`alt`, `summary`, `abbr`).
const MAX_TEXT_ATTRIBUTE_CHARS: usize = 1000;

/// Whether a presentational attribute's value is acceptable.
fn check_attribute(attribute: &str, value: &str) -> bool {
    let v = value.trim();
    match attribute {
        "width" | "height" => is_size(v),
        "border" | "cellpadding" | "cellspacing" | "span" | "colspan" | "rowspan" | "start"
        | "value" => is_small_number(v),
        "size" => {
            // `font size` 1–7 (optionally relative), `hr size` in pixels.
            let digits = v.strip_prefix(['+', '-']).unwrap_or(v);
            is_small_number(digits)
        }
        "bgcolor" | "color" => is_colour_attribute(v),
        "face" => {
            !v.is_empty()
                && v.len() <= 200
                && v.chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, ' ' | ',' | '-' | '_'))
        }
        "align" => one_of(
            v,
            &[
                "left", "right", "center", "justify", "top", "middle", "bottom", "baseline",
            ],
        ),
        "valign" => one_of(v, &["top", "middle", "bottom", "baseline"]),
        "dir" => one_of(v, &["ltr", "rtl", "auto"]),
        "lang" => {
            !v.is_empty()
                && v.len() <= 35
                && v.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        }
        "type" => one_of(v, &["1", "a", "i", "disc", "circle", "square"]),
        "scope" => one_of(v, &["row", "col", "rowgroup", "colgroup"]),
        "nowrap" | "noshade" | "reversed" => true,
        "alt" | "summary" | "abbr" => value.chars().count() <= MAX_TEXT_ATTRIBUTE_CHARS,
        _ => false,
    }
}

fn one_of(value: &str, allowed: &[&str]) -> bool {
    allowed.iter().any(|a| a.eq_ignore_ascii_case(value))
}

/// 1–4 digits.
fn is_small_number(v: &str) -> bool {
    !v.is_empty() && v.len() <= 4 && v.bytes().all(|b| b.is_ascii_digit())
}

/// A width or height: 1–4 digits, optionally `%` or `px`.
fn is_size(v: &str) -> bool {
    let digits = v
        .strip_suffix('%')
        .or_else(|| v.strip_suffix("px"))
        .unwrap_or(v);
    is_small_number(digits)
}

/// `#rgb`, `#rgba`, `#rrggbb`, `#rrggbbaa`, or a colour name (letters only).
fn is_colour_attribute(v: &str) -> bool {
    match v.strip_prefix('#') {
        Some(hex) => is_hex_colour(hex),
        None => !v.is_empty() && v.len() <= 30 && v.bytes().all(|b| b.is_ascii_alphabetic()),
    }
}

fn is_hex_colour(hex: &str) -> bool {
    matches!(hex.len(), 3 | 4 | 6 | 8) && hex.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Longest link kept (the parsed URL, serialised); a longer link loses its
/// address and shows as text.
pub(crate) const MAX_HREF_BYTES: usize = 2048;

/// The link destination to keep: the parsed URL, re-serialised, when it is
/// `http`/`https` with a host and without credentials, or `mailto` (the
/// addresses only: `?subject=`, `body=`, `cc=`, `bcc=` and other header
/// fields are dropped, so a link cannot prepare a message the reader did not
/// see); at most [`MAX_HREF_BYTES`].
pub(crate) fn safe_link(value: &str) -> Option<String> {
    if value.len() > MAX_HREF_BYTES * 4 {
        return None;
    }
    let url = url::Url::parse(value).ok()?;
    let kept = match url.scheme() {
        "http" | "https" => {
            let host = url.host_str()?;
            if host.is_empty() || !url.username().is_empty() || url.password().is_some() {
                return None;
            }
            url.as_str().to_owned()
        }
        "mailto" => {
            let to = url.path();
            if to.is_empty() {
                return None;
            }
            format!("mailto:{to}")
        }
        _ => return None,
    };
    (kept.len() <= MAX_HREF_BYTES).then_some(kept)
}

/// Whether an image source that is not `cid:` or `data:` names a remote
/// image: an absolute URL with a host (`https://`, `ftp://`…) or a
/// protocol-relative one (`//host/…`, which a browser would load over the
/// page's scheme). Anything else (relative paths, `file:`, `javascript:`,
/// unparseable values) is not remote.
fn is_remote_source(value: &str) -> bool {
    let v = value.trim_start_matches(|c: char| c.is_ascii_whitespace() || c.is_ascii_control());
    let mut chars = v.chars();
    if matches!(
        (chars.next(), chars.next()),
        (Some('/' | '\\'), Some('/' | '\\'))
    ) {
        return true;
    }
    match url::Url::parse(value) {
        Ok(url) => url.scheme() != "file" && url.host_str().is_some_and(|h| !h.is_empty()),
        Err(_) => false,
    }
}

/// The image source to keep (`data:` URL), counting what is removed.
fn image_source(context: &Context, value: &str) -> Option<String> {
    let mut counts = context
        .counts
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let scheme = url::Url::parse(value).ok().map(|u| u.scheme().to_owned());
    let bytes: Option<Cow<'_, [u8]>> = match scheme.as_deref() {
        Some("cid") => content_id_of(value)
            .and_then(|id| inline_part(&context.inline, &id))
            .map(|data| Cow::Borrowed(data.as_slice())),
        Some("data") => decode_data_url(value, context.limits.max_image_bytes).map(Cow::Owned),
        _ if is_remote_source(value) => {
            counts.remote_blocked += 1;
            return None;
        }
        _ => None,
    };
    let embedded = bytes.and_then(|data| {
        let kind = raster_type(&data)?;
        if !image::fits(&data) {
            return None;
        }
        let total = counts.embedded_bytes.saturating_add(data.len());
        if data.len() > context.limits.max_image_bytes || total > context.limits.max_images_total {
            return None;
        }
        counts.embedded_bytes = total;
        Some(format!(
            "data:{kind};base64,{}",
            base64::engine::general_purpose::STANDARD.encode(&data)
        ))
    });
    if embedded.is_none() {
        counts.removed += 1;
    }
    embedded
}

/// The Content-ID a `cid:` URL names (RFC 2392: percent-encoded, no angle
/// brackets).
fn content_id_of(value: &str) -> Option<String> {
    let rest = value.trim();
    let rest = rest
        .get(4..)
        .filter(|_| rest[..4].eq_ignore_ascii_case("cid:"))?;
    let decoded: Vec<u8> = percent_decode(rest.as_bytes())?;
    let id = String::from_utf8(decoded).ok()?;
    let id = id.trim().trim_start_matches('<').trim_end_matches('>');
    (!id.is_empty()).then(|| id.to_owned())
}

/// The inline part with this Content-ID (compared exactly, then ignoring ASCII
/// case, as mail programs do).
fn inline_part<'a>(inline: &'a HashMap<String, Vec<u8>>, id: &str) -> Option<&'a Vec<u8>> {
    inline.get(id).or_else(|| {
        inline
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(id))
            .map(|(_, v)| v)
    })
}

fn percent_decode(input: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(input.len());
    let mut i = 0;
    while i < input.len() {
        if input[i] == b'%' {
            let hex = input.get(i + 1..i + 3)?;
            let text = std::str::from_utf8(hex).ok()?;
            out.push(u8::from_str_radix(text, 16).ok()?);
            i += 3;
        } else {
            out.push(input[i]);
            i += 1;
        }
    }
    Some(out)
}

/// The decoded bytes of a base64 `data:` URL of at most `limit` decoded bytes.
/// The media type it declares is ignored (the bytes decide, see
/// [`raster_type`]); a URL that is not base64 is refused.
fn decode_data_url(value: &str, limit: usize) -> Option<Vec<u8>> {
    let value = value.trim();
    let rest = value
        .get(5..)
        .filter(|_| value[..5].eq_ignore_ascii_case("data:"))?;
    let (header, payload) = rest.split_once(',')?;
    if !header.to_ascii_lowercase().ends_with(";base64") {
        return None;
    }
    // Base64 is 4 characters per 3 bytes; refuse what cannot fit before decoding.
    if payload.len() / 4 > limit / 3 + 4 {
        return None;
    }
    let decoded = percent_decode(payload.as_bytes())?;
    let compact: Vec<u8> = decoded
        .into_iter()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    let engine = base64::engine::GeneralPurpose::new(
        &base64::alphabet::STANDARD,
        base64::engine::GeneralPurposeConfig::new()
            .with_decode_padding_mode(base64::engine::DecodePaddingMode::Indifferent),
    );
    let data = engine.decode(compact).ok()?;
    (data.len() <= limit).then_some(data)
}

/// The image type of `data` by its signature: PNG, JPEG, GIF or WebP; `None`
/// for anything else (SVG included).
pub(crate) fn raster_type(data: &[u8]) -> Option<&'static str> {
    if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if data.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("image/jpeg")
    } else if data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if data.len() >= 12 && data.starts_with(b"RIFF") && &data[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}

// --------------------------------------------------------------------- measure

/// Counts start tags and their nesting in serialised, sanitised HTML.
struct Measure {
    elements: Cell<usize>,
    depth: Cell<usize>,
    deepest: Cell<usize>,
}

/// Elements without an end tag among those [`TAGS`] keeps.
const VOID: &[&str] = &["br", "col", "hr", "img", "wbr"];

impl TokenSink for Measure {
    type Handle = ();

    fn process_token(&self, token: HtmlToken, _line: u64) -> TokenSinkResult<()> {
        if let HtmlToken::TagToken(tag) = token {
            let void = VOID.contains(&&*tag.name);
            match tag.kind {
                TagKind::StartTag => {
                    self.elements.set(self.elements.get() + 1);
                    if !void {
                        self.depth.set(self.depth.get() + 1);
                        self.deepest.set(self.deepest.get().max(self.depth.get()));
                    }
                }
                TagKind::EndTag => {
                    if !void {
                        self.depth.set(self.depth.get().saturating_sub(1));
                    }
                }
            }
        }
        TokenSinkResult::Continue
    }
}

/// Elements and deepest nesting of `html`, which must be serialised by
/// `html5ever` (every non-void element has its end tag, so counting tags is
/// exact).
fn measure(html: &str) -> (usize, usize) {
    let sink = Measure {
        elements: Cell::new(0),
        depth: Cell::new(0),
        deepest: Cell::new(0),
    };
    let tokenizer = Tokenizer::new(sink, TokenizerOpts::default());
    let queue = BufferQueue::default();
    queue.push_back(StrTendril::from(html));
    let _ = tokenizer.feed(&queue);
    tokenizer.end();
    (tokenizer.sink.elements.get(), tokenizer.sink.deepest.get())
}

// -------------------------------------------------------------------- styles

/// Longest `style` attribute considered; a longer one is dropped entirely.
const MAX_STYLE_BYTES: usize = 4096;

/// Most declarations kept from one `style` attribute.
const MAX_DECLARATIONS: usize = 64;

/// Most value parts (words, numbers, colours) in one declaration.
const MAX_VALUE_PARTS: usize = 16;

/// What a property's value may contain.
#[derive(Clone, Copy)]
// A table of independent flags, one per kind of value.
#[allow(clippy::struct_excessive_bools)]
struct Rule {
    /// Non-negative lengths and percentages (bounded, see [`length_cap`]) and
    /// unitless zero.
    lengths: bool,
    /// Non-negative unitless numbers (line height, font weight).
    numbers: bool,
    /// Colours: `#hex`, `rgb()`/`rgba()`/`hsl()`/`hsla()` with numbers, and any
    /// keyword (colour names).
    colours: bool,
    /// Quoted strings and commas (font families).
    families: bool,
    /// Allowed keywords; `None` with `colours` or `families` means any plain
    /// keyword.
    keywords: Option<&'static [&'static str]>,
}

const NONE: Rule = Rule {
    lengths: false,
    numbers: false,
    colours: false,
    families: false,
    keywords: None,
};

const BORDER_STYLES: &[&str] = &[
    "none", "hidden", "solid", "dashed", "dotted", "double", "groove", "ridge", "inset", "outset",
];
const BORDER: &[&str] = &[
    "none", "hidden", "solid", "dashed", "dotted", "double", "groove", "ridge", "inset", "outset",
    "thin", "medium", "thick",
];

/// The rule for a property; `None` for properties that are not allowed.
#[allow(clippy::too_many_lines)] // one table
fn rule_for(property: &str) -> Option<Rule> {
    let keywords = |k: &'static [&'static str]| Rule {
        keywords: Some(k),
        ..NONE
    };
    let lengths = |k: &'static [&'static str]| Rule {
        lengths: true,
        keywords: Some(k),
        ..NONE
    };
    let colour = Rule {
        colours: true,
        ..NONE
    };
    Some(match property {
        "color"
        | "background-color"
        | "border-color"
        | "border-top-color"
        | "border-right-color"
        | "border-bottom-color"
        | "border-left-color"
        | "text-decoration-color" => colour,
        "font-family" => Rule {
            families: true,
            ..NONE
        },
        "font-size" => lengths(&[
            "xx-small", "x-small", "small", "medium", "large", "x-large", "xx-large", "smaller",
            "larger",
        ]),
        "font-weight" => Rule {
            numbers: true,
            keywords: Some(&["normal", "bold", "bolder", "lighter"]),
            ..NONE
        },
        "font-style" => keywords(&["normal", "italic", "oblique"]),
        "font-variant" => keywords(&["normal", "small-caps"]),
        "line-height" => Rule {
            lengths: true,
            numbers: true,
            keywords: Some(&["normal"]),
            ..NONE
        },
        "letter-spacing" | "word-spacing" => lengths(&["normal"]),
        "text-align" => keywords(&["left", "right", "center", "justify", "start", "end"]),
        "text-decoration" | "text-decoration-line" => Rule {
            colours: true,
            keywords: Some(&[
                "none",
                "underline",
                "overline",
                "line-through",
                "solid",
                "double",
                "dotted",
                "dashed",
                "wavy",
            ]),
            ..NONE
        },
        "text-decoration-style" => keywords(&["solid", "double", "dotted", "dashed", "wavy"]),
        "text-transform" => keywords(&["none", "capitalize", "uppercase", "lowercase"]),
        "vertical-align" => lengths(&[
            "baseline",
            "sub",
            "super",
            "top",
            "text-top",
            "middle",
            "bottom",
            "text-bottom",
        ]),
        "white-space" => keywords(&[
            "normal",
            "nowrap",
            "pre",
            "pre-wrap",
            "pre-line",
            "break-spaces",
        ]),
        "word-break" => keywords(&["normal", "break-all", "keep-all", "break-word"]),
        "overflow-wrap" | "word-wrap" => keywords(&["normal", "break-word", "anywhere"]),
        "direction" => keywords(&["ltr", "rtl"]),
        "margin" | "margin-top" | "margin-right" | "margin-bottom" | "margin-left" => {
            lengths(&["auto"])
        }
        "padding" | "padding-top" | "padding-right" | "padding-bottom" | "padding-left" => {
            lengths(&[])
        }
        "border" | "border-top" | "border-right" | "border-bottom" | "border-left" => Rule {
            lengths: true,
            colours: true,
            keywords: Some(BORDER),
            ..NONE
        },
        "border-width"
        | "border-top-width"
        | "border-right-width"
        | "border-bottom-width"
        | "border-left-width" => lengths(&["thin", "medium", "thick"]),
        "border-style"
        | "border-top-style"
        | "border-right-style"
        | "border-bottom-style"
        | "border-left-style" => keywords(BORDER_STYLES),
        "text-indent"
        | "border-radius"
        | "border-top-left-radius"
        | "border-top-right-radius"
        | "border-bottom-right-radius"
        | "border-bottom-left-radius"
        | "border-spacing" => lengths(&[]),
        "border-collapse" => keywords(&["collapse", "separate"]),
        "width" | "height" | "min-width" | "min-height" => lengths(&["auto"]),
        "max-width" | "max-height" => lengths(&["none"]),
        "table-layout" => keywords(&["auto", "fixed"]),
        "caption-side" => keywords(&["top", "bottom"]),
        "empty-cells" => keywords(&["show", "hide"]),
        "list-style-type" => keywords(&[
            "disc",
            "circle",
            "square",
            "decimal",
            "lower-alpha",
            "upper-alpha",
            "lower-latin",
            "upper-latin",
            "lower-roman",
            "upper-roman",
            "none",
        ]),
        "list-style-position" => keywords(&["inside", "outside"]),
        "display" => keywords(&[
            "block",
            "inline",
            "inline-block",
            "list-item",
            "table",
            "table-row",
            "table-cell",
            "table-row-group",
            "table-header-group",
            "table-footer-group",
            "none",
        ]),
        "float" => keywords(&["left", "right", "none"]),
        "clear" => keywords(&["left", "right", "both", "none"]),
        _ => return None,
    })
}

/// Keywords every property accepts.
const GLOBAL_KEYWORDS: &[&str] = &["inherit", "initial", "unset"];

/// Colour functions; their arguments may be numbers, percentages, angles in
/// degrees, commas and `/`.
const COLOUR_FUNCTIONS: &[&str] = &["rgb", "rgba", "hsl", "hsla"];

/// The largest value of a length in `unit` (lower case); `None` for units that
/// are not allowed (viewport units among them, which could size an element to
/// cover the frame).
fn length_cap(unit: &str) -> Option<f32> {
    Some(match unit {
        "px" => 2000.0,
        "pt" => 1500.0,
        "pc" => 125.0,
        "em" | "rem" | "ex" | "ch" => 100.0,
        "cm" => 50.0,
        "mm" => 500.0,
        "in" => 20.0,
        _ => return None,
    })
}

/// The largest percentage.
const PERCENT_CAP: f32 = 1000.0;

/// A `style` attribute with only allowed properties and checked values, written
/// from the parsed tokens (`name:value;name:value`); empty when nothing is left.
///
/// Refused outright: attributes longer than [`MAX_STYLE_BYTES`] and any
/// backslash (CSS escapes). Each declaration is kept only when its property has
/// a [`Rule`] and every part of its value fits it: no `url()`, `image()`,
/// `expression()`, `var()`, `attr()`, `calc()` or any other function except the
/// colour functions, no `@` rules, no `!important`, no negative numbers, no
/// `position`, `top`/`left`, `z-index`, `transform`, `behavior`, `background`
/// shorthand or images, `content`, `cursor`, `filter`. Numbers are written as
/// they appeared (after checking that they are plain decimals), so the result
/// is a fixed point.
pub(crate) fn sanitize_style(input: &str) -> String {
    if input.len() > MAX_STYLE_BYTES || input.contains('\\') {
        return String::new();
    }
    let mut parser = Parser::new(input);
    let mut out: Vec<String> = Vec::new();
    while !parser.is_exhausted() && out.len() < MAX_DECLARATIONS {
        let declaration = parser.parse_until_after(Delimiter::Semicolon, |p| {
            let name = p.expect_ident()?.to_ascii_lowercase();
            p.expect_colon()?;
            let rule = rule_for(&name).ok_or_else(|| ParseError::custom(()))?;
            let value = style_value(p, rule)?;
            Ok::<_, ParseError<()>>(format!("{name}:{value}"))
        });
        if let Ok(d) = declaration {
            out.push(d);
        }
    }
    out.join(";")
}

/// The value of one declaration, checked against `rule`.
fn style_value(p: &mut Parser<'_>, rule: Rule) -> Result<String, ParseError<()>> {
    let mut parts: Vec<String> = Vec::new();
    let mut space = false;
    loop {
        let start = p.position();
        let token = match p.next_including_whitespace() {
            Ok(t) => t.clone(),
            Err(_) => break,
        };
        let source = p.slice_from(start);
        let part = match token {
            Token::WhiteSpace(_) => {
                space = !parts.is_empty();
                continue;
            }
            Token::Ident(word) => keyword(&word, rule),
            Token::Number { value, .. }
                if (rule.numbers || (rule.lengths && value == 0.0)) && plain_number(source, "") =>
            {
                (0.0..=10000.0).contains(&value).then(|| source.to_owned())
            }
            Token::Percentage { unit_value, .. } if rule.lengths && plain_number(source, "%") => {
                (0.0..=PERCENT_CAP / 100.0)
                    .contains(&unit_value)
                    .then(|| source.to_owned())
            }
            Token::Dimension {
                value, ref unit, ..
            } if rule.lengths => {
                let unit = unit.to_ascii_lowercase();
                length_cap(&unit)
                    .filter(|cap| (0.0..=*cap).contains(&value) && plain_number(source, &unit))
                    .map(|_| source.to_ascii_lowercase())
            }
            Token::Hash(ref hex) | Token::IDHash(ref hex) if rule.colours && is_hex_colour(hex) => {
                Some(format!("#{}", hex.to_ascii_lowercase()))
            }
            Token::QuotedString(ref s) if rule.families && is_family_name(s) => {
                Some(format!("'{s}'"))
            }
            Token::Comma if rule.families => Some(",".to_owned()),
            Token::Function(ref name) if rule.colours => {
                let name = name.to_ascii_lowercase();
                if COLOUR_FUNCTIONS.contains(&name.as_str()) {
                    let args = p.parse_nested_block(colour_arguments)?;
                    Some(format!("{name}({args})"))
                } else {
                    None
                }
            }
            _ => None,
        };
        let Some(part) = part else {
            return Err(ParseError::custom(()));
        };
        if space && part != "," && parts.last().is_some_and(|l| l != ",") {
            parts.push(" ".to_owned());
        }
        space = false;
        parts.push(part);
        if parts.len() > MAX_VALUE_PARTS * 2 {
            return Err(ParseError::custom(()));
        }
    }
    if parts.is_empty() {
        return Err(ParseError::custom(()));
    }
    Ok(parts.concat())
}

/// A keyword allowed by `rule`, lower case.
fn keyword(word: &str, rule: Rule) -> Option<String> {
    let lower = word.to_ascii_lowercase();
    let plain = !lower.is_empty()
        && lower.len() <= 40
        && lower.starts_with(|c: char| c.is_ascii_alphabetic())
        && lower.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    if !plain {
        return None;
    }
    let allowed = GLOBAL_KEYWORDS.contains(&lower.as_str())
        || match rule.keywords {
            Some(list) => list.contains(&lower.as_str()),
            None => rule.colours || rule.families,
        };
    allowed.then_some(lower)
}

/// Whether `source` is a plain decimal number followed by exactly `unit`:
/// digits with at most one `.`, no sign, no exponent.
fn plain_number(source: &str, unit: &str) -> bool {
    let Some(number) = source
        .len()
        .checked_sub(unit.len())
        .and_then(|n| source.get(..n))
        .filter(|_| source[source.len() - unit.len()..].eq_ignore_ascii_case(unit))
    else {
        return false;
    };
    !number.is_empty()
        && number.bytes().filter(|b| *b == b'.').count() <= 1
        && number.bytes().all(|b| b.is_ascii_digit() || b == b'.')
        && number.bytes().any(|b| b.is_ascii_digit())
}

/// A quoted font family name: letters, digits, spaces, `-` and `_`.
fn is_family_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 100
        && s.chars()
            .all(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_'))
}

/// The arguments of a colour function: non-negative numbers, percentages and
/// degrees, commas and `/`, written compactly.
fn colour_arguments(p: &mut Parser<'_>) -> Result<String, ParseError<()>> {
    let mut out = String::new();
    let mut space = false;
    let mut count = 0;
    loop {
        let start = p.position();
        let token = match p.next_including_whitespace() {
            Ok(t) => t.clone(),
            Err(_) => break,
        };
        let source = p.slice_from(start);
        let part = match token {
            Token::WhiteSpace(_) => {
                space = !out.is_empty();
                continue;
            }
            Token::Number { value, .. }
                if (0.0..=360.0).contains(&value) && plain_number(source, "") =>
            {
                source.to_owned()
            }
            Token::Percentage { unit_value, .. }
                if (0.0..=1.0).contains(&unit_value) && plain_number(source, "%") =>
            {
                source.to_owned()
            }
            Token::Dimension {
                value, ref unit, ..
            } if unit.eq_ignore_ascii_case("deg")
                && (0.0..=360.0).contains(&value)
                && plain_number(source, "deg") =>
            {
                source.to_ascii_lowercase()
            }
            Token::Comma => ",".to_owned(),
            Token::Delim('/') => "/".to_owned(),
            _ => return Err(ParseError::custom(())),
        };
        if space && part != "," && !out.ends_with(',') {
            out.push(' ');
        }
        space = false;
        out.push_str(&part);
        count += 1;
        if count > 12 {
            return Err(ParseError::custom(()));
        }
    }
    if out.is_empty() {
        return Err(ParseError::custom(()));
    }
    Ok(out)
}

#[path = "html_image.rs"]
mod image;

#[path = "html_bound.rs"]
mod bound;

#[cfg(test)]
#[path = "html_tests.rs"]
mod tests;
