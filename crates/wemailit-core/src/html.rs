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
//!   refused); `http(s)` links need a host that is an IP address or a name of
//!   ASCII letters, digits, `.` and `-` only ([`is_plain_link_host`]; Punycode
//!   is fine, `_` or `!` is not) and may not carry a user name or
//!   password (`https://bank.example@evil.example`); `mailto:` links keep one
//!   plain address only ([`mail_address`]; no `?subject=`, `body=`, `cc=`,
//!   `bcc=`). The href is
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
//!   ([`SafeHtml::remote_images_blocked`]); the `http`/`https` ones are listed
//!   ([`SafeHtml::remote_sources`], at most [`MAX_REMOTE_PICTURES`] distinct
//!   addresses). Only when the engine fetched a listed address's picture for
//!   Load Images ([`sanitize_with`]) is that picture judged like an inline
//!   part and embedded as a `data:` URL; the document never refers to a
//!   remote address. Anything else loses its `src` and
//!   is counted as removed. An image without `src` shows its `alt` text.
//! - **Inline styles**: parsed with `cssparser` and kept only for an allow-list
//!   of properties with checked values ([`sanitize_style`]). `<style>` elements
//!   are removed.
//!
//! # Limits
//!
//! HTML larger than [`HtmlLimits::max_html_bytes`] is not processed. A
//! token-level pre-filter ([`filter`]) first writes the message out again with
//! only the attributes the sanitiser could keep, so the tree builder never sees
//! a long attribute list (it also drops U+0000, `selectedcontent` and tags with
//! odd names; see there for the little this can change). Before each `ammonia` pass, the same tree builder
//! runs on the same input into a counting sink ([`bound`]) that stops at twice
//! the element and depth limits, at the attribute limits (copies included), at
//! a budget of steps `ammonia`'s document takes over lists of children
//! (finding a sibling to insert before, removing a child), at a count of
//! parse errors (which `ammonia`'s document keeps) or at a third of the time
//! left, so no input makes the real pass build more than that. The attribute filter stops at the deadline and at a budget of bytes it
//! writes anew. Inline parts are judged once ([`MAX_INLINE_PARTS`]), at most
//! [`MAX_IMAGE_SOURCES`] image sources are examined, and all images together
//! may declare at most [`image::MAX_MESSAGE_PIXELS`].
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
    /// Most attributes on all elements the tree builder creates in one pass
    /// (copies of recreated formatting elements included).
    pub max_attributes: usize,
    /// Most attributes on one element.
    pub max_element_attributes: usize,
    /// Most bytes of attribute names and values on all elements the tree
    /// builder creates in one pass, as a multiple of the pass's input length
    /// (plus [`ATTRIBUTE_BYTES_ALLOWANCE`]).
    pub attribute_bytes_ratio: usize,
    /// Most steps `ammonia`'s document may take over lists of children and
    /// attributes in one pass (finding siblings, inserting and removing
    /// children; see [`bound`]).
    pub max_tree_steps: usize,
    /// Most parse errors in one pass (`ammonia`'s document keeps them all).
    pub max_parse_errors: usize,
}

/// Attribute bytes allowed in one pass on top of
/// [`HtmlLimits::attribute_bytes_ratio`] times its input: sloppy mail that
/// leaves a `<font face=… size=… color=…>` open recreates it in every later
/// paragraph, more bytes than the paragraph itself. Safe to allow: the
/// attribute count bounds the copies and the filter's rewritten-bytes budget
/// what each costs to rewrite.
pub(crate) const ATTRIBUTE_BYTES_ALLOWANCE: usize = 1024 * 1024;

/// Most bytes `html5ever`'s serialiser may scan, in one pass, past the `&`
/// and 0xC2 bytes it escapes (see [`bound`]: for each, it looks for the next
/// `<` or `>` in all the rest of the text node, so a long text of `&` or
/// U+00A0 is quadratic; 2 MiB of `&` measured 113 s). At about 40 GB/s on the
/// development machine, this is about 0.1 s; a 100 KB paragraph of `&nbsp;`
/// scans about 0.3·10⁹.
pub(crate) const MAX_ESCAPE_SCAN: u64 = 5_000_000_000;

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
#[derive(Debug, Clone, Default, PartialEq, Eq)]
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
    /// Remote images shown from pictures the engine fetched for this message
    /// ([`sanitize_with`]'s `remote`); 0 when none were given.
    pub remote_images_loaded: u32,
    /// The remote images WeMailIt may fetch (`http`/`https` addresses without
    /// a user name or password), distinct, in document order, at most
    /// [`MAX_REMOTE_PICTURES`], each with how many images use it. Only these
    /// addresses are ever fetched: a client never names an address itself.
    pub remote_sources: Vec<RemoteSource>,
    /// Remote images whose address would be fetchable but comes after the
    /// first [`MAX_REMOTE_PICTURES`] distinct ones (or past
    /// [`MAX_REMOTE_SOURCE_BYTES`] of addresses): never fetched.
    pub remote_images_over_limit: u32,
}

/// One address remote images of a message load from (see
/// [`SafeHtml::remote_sources`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteSource {
    /// The address, as the URL parser serialises it (no fragment, no
    /// credentials, `http` or `https`).
    pub address: String,
    /// Images of the message that use it.
    pub images: u32,
}

/// Most distinct remote picture addresses of one message that are listed, and
/// so ever fetched (Load Images; the design's limit of 50 pictures).
pub const MAX_REMOTE_PICTURES: usize = 50;

/// Most bytes of all listed remote picture addresses of one message together
/// (each is at most [`MAX_HREF_BYTES`]); addresses past it are left out like
/// those past [`MAX_REMOTE_PICTURES`].
pub const MAX_REMOTE_SOURCE_BYTES: usize = 32 * 1024;

/// Bytes of the remote picture addresses `safe` lists.
pub(crate) fn listed_bytes(safe: &SafeHtml) -> usize {
    safe.remote_sources
        .iter()
        .map(|s| s.address.len())
        .fold(0, usize::saturating_add)
}

/// Most inline parts of one message judged as images; `cid:` references to
/// the others find nothing.
pub(crate) const MAX_INLINE_PARTS: usize = 256;

/// Most image sources examined in one message; the images past it lose their
/// source and are counted as removed.
pub(crate) const MAX_IMAGE_SOURCES: usize = 2000;

/// What an inline part is worth as an image, judged once per message.
#[derive(Debug)]
enum Verdict {
    /// Shown: its `data:` URL, decoded bytes and pixels.
    Accepted {
        url: String,
        bytes: usize,
        pixels: u64,
    },
    /// Not a raster image within the limits.
    Refused,
}

/// What happened while sanitising (images, and why the filter stopped).
#[derive(Debug, Default)]
struct Counts {
    remote_blocked: u32,
    remote_loaded: u32,
    /// Fetchable remote addresses, distinct, in document order (at most
    /// [`MAX_REMOTE_PICTURES`]), and where each is in the list.
    remote_listed: Vec<RemoteSource>,
    remote_index: HashMap<String, usize>,
    /// Images of fetchable addresses past the list.
    remote_over_limit: u32,
    /// Bytes of the listed addresses ([`MAX_REMOTE_SOURCE_BYTES`]).
    remote_listed_bytes: usize,
    removed: u32,
    /// Decoded image bytes embedded so far.
    embedded_bytes: usize,
    /// Image pixels embedded so far ([`image::pixels`]).
    embedded_pixels: u64,
    /// Image sources examined ([`MAX_IMAGE_SOURCES`]).
    sources: usize,
    /// Bytes of attribute values the filter wrote anew (images aside).
    rewritten: usize,
    /// Set when the filter stopped keeping anything: the deadline passed or
    /// it wrote too much.
    stop: Option<HtmlProblem>,
}

/// What the attribute filter needs: the message's judged inline parts, the
/// limits of this pass and the running counts.
struct Context {
    /// Lower-cased Content-ID (without `<>`) to verdict.
    images: HashMap<String, Verdict>,
    /// Remote address ([`remote_address`]) to the verdict on the picture the
    /// engine fetched from it (Load Images); empty otherwise.
    remote: HashMap<String, Verdict>,
    limits: HtmlLimits,
    deadline: Instant,
    /// Most image bytes and pixels embedded (no limit in later passes, whose
    /// images were counted in the first).
    max_images_total: usize,
    max_pixels_total: u64,
    /// Most bytes of attribute values the filter may write anew.
    max_rewritten: usize,
    counts: Mutex<Counts>,
}

impl Context {
    /// The context of a pass over `base` bytes; `first` for the first pass.
    fn new(
        images: HashMap<String, Verdict>,
        remote: HashMap<String, Verdict>,
        limits: HtmlLimits,
        deadline: Instant,
        base: usize,
        first: bool,
    ) -> Arc<Self> {
        Arc::new(Self {
            images,
            remote,
            limits,
            deadline,
            max_images_total: if first {
                limits.max_images_total
            } else {
                usize::MAX
            },
            max_pixels_total: if first {
                image::MAX_MESSAGE_PIXELS
            } else {
                u64::MAX
            },
            max_rewritten: base
                .saturating_mul(REWRITTEN_RATIO)
                .saturating_add(REWRITTEN_ALLOWANCE),
            counts: Mutex::new(Counts::default()),
        })
    }

    fn counts(&self) -> std::sync::MutexGuard<'_, Counts> {
        self.counts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// The attribute filter writes new values (links, styles, clamped numbers)
/// of at most this many times the pass's input length, plus
/// [`REWRITTEN_ALLOWANCE`]; past it the pass stops ([`HtmlProblem::TooComplex`]).
/// Embedded images are bounded by the image limits instead. This bounds what
/// `ammonia` allocates for attributes independently of the bounded run's
/// model (a link is at most three times its input when percent-encoded).
const REWRITTEN_RATIO: usize = 4;

/// See [`REWRITTEN_RATIO`].
const REWRITTEN_ALLOWANCE: usize = 1024 * 1024;

/// Runs `f`, turning a panic into [`HtmlProblem::Unsafe`]. (Panics unwind in
/// every profile of this workspace; see the `compile_error!` on
/// `panic = "abort"` above.)
fn guarded<T>(f: impl FnOnce() -> T) -> Result<T, HtmlProblem> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).map_err(|_| HtmlProblem::Unsafe)
}

/// Sanitises `html`, embedding the `inline` image parts (Content-ID without
/// angle brackets → decoded bytes, at most [`MAX_INLINE_PARTS`] considered,
/// the first of equal Content-IDs ignoring case wins) that `cid:` URLs refer
/// to. Gives up with [`HtmlProblem::TimedOut`] once `deadline` has passed
/// (checked between stages, while the tokenizer and tree builder run, and in
/// the attribute filter).
///
/// # Errors
///
/// The [`HtmlProblem`] that keeps it from being shown.
#[cfg(test)]
pub(crate) fn sanitize(
    html: &str,
    inline: impl IntoIterator<Item = (String, Vec<u8>)>,
    limits: HtmlLimits,
    deadline: Instant,
) -> Result<SafeHtml, HtmlProblem> {
    sanitize_with(html, inline, Vec::new(), limits, deadline)
}

/// [`sanitize`] with the pictures the engine fetched for the message's remote
/// images (Load Images): `remote` maps an address of
/// [`SafeHtml::remote_sources`] to the bytes fetched from it. Each is judged
/// exactly like an inline part (PNG, JPEG, GIF or WebP by its bytes, the
/// header's size, the byte and pixel limits, shared with the inline images);
/// an image whose address has no picture, or one that is refused, stays
/// blocked. Empty: every remote image is blocked.
///
/// # Errors
///
/// The [`HtmlProblem`] that keeps it from being shown.
pub(crate) fn sanitize_with(
    html: &str,
    inline: impl IntoIterator<Item = (String, Vec<u8>)>,
    remote: Vec<(String, Vec<u8>)>,
    limits: HtmlLimits,
    deadline: Instant,
) -> Result<SafeHtml, HtmlProblem> {
    if html.len() > limits.max_html_bytes {
        return Err(HtmlProblem::TooLarge);
    }
    let images = guarded(|| judge_images(inline, limits, deadline))??;
    let remote = guarded(|| judge_remote(remote, limits, deadline))??;
    let filtered = guarded(|| filter::run(html, deadline))?.ok_or(HtmlProblem::TimedOut)?;
    let context = Context::new(images, remote, limits, deadline, html.len(), true);
    // The first pass's attribute bytes are charged against the message's own
    // length: the filter only escapes, so its output can be longer.
    let mut current = clean(&filtered.html, html.len(), &context)?;
    // Later passes see images that are already `data:` URLs (or gone), so they
    // need no inline parts, and their bytes were counted once already.
    let again = |base: usize| {
        Context::new(
            HashMap::new(),
            HashMap::new(),
            limits,
            deadline,
            base,
            false,
        )
    };
    // Sanitise the result again until it no longer changes. The second pass
    // usually gives the canonical form (when the first removes an attribute,
    // `ammonia` may leave the others in another order); a few inputs take
    // longer, such as `<pre>` followed by several line feeds (the parser drops
    // one leading line feed per pass and the serialiser does not add it back).
    // Output that has not settled after `MAX_PASSES` is refused.
    let mut passes = 1;
    loop {
        let next = clean(&current, current.len(), &again(current.len()))?;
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
    if Instant::now() >= deadline {
        return Err(HtmlProblem::TimedOut);
    }
    let (elements, depth) = guarded(|| measure(&current))?;
    if elements > limits.max_elements || depth > limits.max_depth {
        return Err(HtmlProblem::TooComplex);
    }
    let mut counts = context.counts();
    Ok(SafeHtml {
        html: current,
        remote_images_blocked: counts.remote_blocked,
        images_removed: counts.removed,
        remote_images_loaded: counts.remote_loaded,
        remote_sources: std::mem::take(&mut counts.remote_listed),
        remote_images_over_limit: counts.remote_over_limit,
    })
}

/// The judged remote pictures: at most [`MAX_REMOTE_PICTURES`], keyed by
/// address, the first of equal addresses kept.
fn judge_remote(
    remote: Vec<(String, Vec<u8>)>,
    limits: HtmlLimits,
    deadline: Instant,
) -> Result<HashMap<String, Verdict>, HtmlProblem> {
    let mut judged = HashMap::new();
    for (address, data) in remote.into_iter().take(MAX_REMOTE_PICTURES) {
        if Instant::now() >= deadline {
            return Err(HtmlProblem::TimedOut);
        }
        judged
            .entry(address)
            .or_insert_with(|| judge(&data, limits.max_image_bytes));
    }
    Ok(judged)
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

/// The judged inline parts (see [`Verdict`]): at most [`MAX_INLINE_PARTS`],
/// keyed by lower-cased Content-ID, the first of equal keys kept.
fn judge_images(
    inline: impl IntoIterator<Item = (String, Vec<u8>)>,
    limits: HtmlLimits,
    deadline: Instant,
) -> Result<HashMap<String, Verdict>, HtmlProblem> {
    let mut images = HashMap::new();
    for (id, data) in inline.into_iter().take(MAX_INLINE_PARTS) {
        if Instant::now() >= deadline {
            return Err(HtmlProblem::TimedOut);
        }
        images
            .entry(id.to_ascii_lowercase())
            .or_insert_with(|| judge(&data, limits.max_image_bytes));
    }
    Ok(images)
}

/// The verdict on one image's bytes: the size limit first, then the type,
/// then its header.
fn judge(data: &[u8], max_bytes: usize) -> Verdict {
    if data.len() > max_bytes {
        return Verdict::Refused;
    }
    let Some(kind) = raster_type(data) else {
        return Verdict::Refused;
    };
    match image::pixels(data) {
        Some(pixels) => Verdict::Accepted {
            url: data_url(kind, data),
            bytes: data.len(),
            pixels,
        },
        None => Verdict::Refused,
    }
}

fn data_url(kind: &str, data: &[u8]) -> String {
    format!(
        "data:{kind};base64,{}",
        base64::engine::general_purpose::STANDARD.encode(data)
    )
}

/// One `ammonia` pass with the allow-list, after the tree builder has been run
/// within bounds on the same input ([`bound`]): twice the result's limits, as
/// elements that are removed count there too, the attribute limits (bytes as a
/// multiple of `base` plus [`ATTRIBUTE_BYTES_ALLOWANCE`]), the step and parse
/// error budgets, and a third of the time left, so that `ammonia`, which
/// runs the same parser and more, has time to finish before the deadline.
fn clean(html: &str, base: usize, context: &Arc<Context>) -> Result<String, HtmlProblem> {
    let limits = context.limits;
    let deadline = context.deadline;
    let now = Instant::now();
    if now >= deadline {
        return Err(HtmlProblem::TimedOut);
    }
    let bounds = bound::Bounds {
        max_nodes: limits.max_elements.saturating_mul(2),
        max_depth: limits.max_depth.saturating_mul(2),
        max_attributes: limits.max_attributes,
        max_attribute_bytes: base
            .saturating_mul(limits.attribute_bytes_ratio)
            .saturating_add(ATTRIBUTE_BYTES_ALLOWANCE),
        max_element_attributes: limits.max_element_attributes,
        max_steps: limits.max_tree_steps,
        max_errors: limits.max_parse_errors,
        max_escape_scan: MAX_ESCAPE_SCAN,
        deadline: now + deadline.saturating_duration_since(now) / 3,
    };
    guarded(|| bound::run(html, bounds))?.map_err(|stop| match stop {
        bound::Stop::Deadline => HtmlProblem::TimedOut,
        bound::Stop::Nodes
        | bound::Stop::Depth
        | bound::Stop::Work
        | bound::Stop::Attributes
        | bound::Stop::Steps
        | bound::Stop::Errors
        | bound::Stop::Escapes => HtmlProblem::TooComplex,
    })?;
    if Instant::now() >= deadline {
        return Err(HtmlProblem::TimedOut);
    }
    let tags: HashSet<&str> = TAGS.iter().copied().collect();
    let removed: HashSet<&str> = REMOVED_WITH_CONTENT.iter().copied().collect();
    let generic: HashSet<&str> = GENERIC_ATTRIBUTES.iter().copied().collect();
    let schemes: HashSet<&str> = SCHEMES_TO_FILTER.iter().copied().collect();
    let filter_context = Arc::clone(context);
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
            filter_attribute(&filter_context, element, attribute, value)
        });
    // `ammonia` panics only on an inconsistent configuration (which every test
    // run would show); a panic is still turned into "not shown", never into
    // unsanitised output.
    let out = guarded(|| builder.clean(html).to_string())?;
    if let Some(problem) = context.counts().stop {
        return Err(problem);
    }
    Ok(out)
}

/// The attribute filter: returns the value to keep (possibly rewritten), or
/// `None` to drop the attribute. Once the deadline has passed, or the values
/// it wrote anew exceed [`Context::max_rewritten`], it drops everything and
/// the pass fails.
fn filter_attribute<'u>(
    context: &Context,
    element: &str,
    attribute: &str,
    value: &'u str,
) -> Option<Cow<'u, str>> {
    let mut counts = context.counts();
    if counts.stop.is_some() {
        return None;
    }
    if Instant::now() >= context.deadline {
        counts.stop = Some(HtmlProblem::TimedOut);
        return None;
    }
    let kept = match (element, attribute) {
        ("a", "href") => safe_link(value).map(Cow::Owned),
        // Set by the builder on every link before this filter runs; only those
        // exact values pass (the sender's own `target` and `rel` were already
        // dropped as not allowed).
        ("a", "target") => (value == "_blank").then_some(Cow::Borrowed(value)),
        ("a", "rel") => (value == LINK_REL).then_some(Cow::Borrowed(value)),
        ("img", "src") => return image_source(context, &mut counts, value).map(Cow::Owned),
        (_, "style") => {
            let style = sanitize_style(value);
            (!style.is_empty()).then_some(Cow::Owned(style))
        }
        (_, "colspan" | "span") => clamp_number(value, MAX_COLSPAN),
        (_, "rowspan") => clamp_number(value, MAX_ROWSPAN),
        _ => check_attribute(attribute, value).then_some(Cow::Borrowed(value)),
    };
    if let Some(Cow::Owned(new)) = &kept {
        counts.rewritten = counts.rewritten.saturating_add(new.len());
        if counts.rewritten > context.max_rewritten {
            counts.stop = Some(HtmlProblem::TooComplex);
            return None;
        }
    }
    kept
}

/// Largest `colspan` and `span` kept (larger ones are lowered to it).
const MAX_COLSPAN: u32 = 100;

/// Largest `rowspan` kept (larger ones are lowered to it).
const MAX_ROWSPAN: u32 = 1000;

/// A span count of 1–4 digits, lowered to `max`.
fn clamp_number(value: &str, max: u32) -> Option<Cow<'_, str>> {
    let v = value.trim();
    if !is_small_number(v) {
        return None;
    }
    let n: u32 = v.parse().ok()?;
    Some(if n > max {
        Cow::Owned(max.to_string())
    } else {
        Cow::Borrowed(value)
    })
}

/// Longest free-text attribute value kept (`alt`, `summary`, `abbr`).
const MAX_TEXT_ATTRIBUTE_CHARS: usize = 1000;

/// Whether a presentational attribute's value is acceptable.
fn check_attribute(attribute: &str, value: &str) -> bool {
    let v = value.trim();
    match attribute {
        "width" | "height" => is_size(v),
        "border" | "cellpadding" | "cellspacing" | "start" | "value" => is_small_number(v),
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
/// address and shows as text. Also the longest address the desktop app hands
/// to the default browser or mail program.
pub const MAX_HREF_BYTES: usize = 2048;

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
            if !is_plain_link_host(&url) || !url.username().is_empty() || url.password().is_some() {
                return None;
            }
            url.as_str().to_owned()
        }
        "mailto" => format!("mailto:{}", mail_address(url.path())?),
        _ => return None,
    };
    (kept.len() <= MAX_HREF_BYTES).then_some(kept)
}

/// Whether `url` has a host a link may point to: an IP address, or a name of
/// ASCII letters, digits, `.` and `-` only (after the parser's IDNA step, so an
/// international name is kept in its Punycode form). A name with `_`, `~`, `!`,
/// `$`, `&`, `*`, `+`, `,`, `;`, `=` or another character the URL standard lets
/// through in a host is refused: no mail server or web site needs one, and such
/// a name only serves to confuse whatever later receives the address. Used by
/// the sanitiser for every `http`/`https` link and by the desktop app before it
/// hands an address to the default browser.
pub fn is_plain_link_host(url: &url::Url) -> bool {
    match url.host() {
        Some(url::Host::Domain(name)) => {
            !name.is_empty()
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
        }
        Some(url::Host::Ipv4(_) | url::Host::Ipv6(_)) => true,
        None => false,
    }
}

/// The one address of a `mailto:` link's path (percent-decoded), when it is a
/// plain `local@domain`: the local part of ASCII letters, digits and
/// `. ! ' * + _ ~ -`, the domain of dot-separated labels of ASCII letters,
/// digits and `-`. Anything else (several recipients, a decoded `?`, `&`,
/// `,`, `;`, `#`, `%`, spaces or control characters, quoted local parts,
/// non-ASCII) refuses the link, so a link cannot smuggle header fields past
/// the dropped query (`%3Fbcc=`).
fn mail_address(path: &str) -> Option<String> {
    let decoded = String::from_utf8(percent_decode(path.as_bytes())?).ok()?;
    let (local, domain) = decoded.split_once('@')?;
    let local_ok = !local.is_empty()
        && local.len() <= 64
        && local
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".!'*+_~-".contains(&b));
    let domain_ok = !domain.is_empty()
        && domain.len() <= 255
        && domain.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        });
    (local_ok && domain_ok).then_some(decoded)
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

/// The address WeMailIt may fetch a remote image from (Load Images): an
/// `http` or `https` URL (a protocol-relative `//host/…` is `https`) with a
/// plain host ([`is_plain_link_host`]) and without a user name or password,
/// serialised by the URL parser without its fragment, at most
/// [`MAX_HREF_BYTES`]. `None` for anything else, which is never fetched.
pub(crate) fn remote_address(value: &str) -> Option<String> {
    if value.len() > MAX_HREF_BYTES * 4 {
        return None;
    }
    let v = value.trim_matches(|c: char| c.is_ascii_whitespace() || c.is_ascii_control());
    let mut chars = v.chars();
    let relative = matches!(
        (chars.next(), chars.next()),
        (Some('/' | '\\'), Some('/' | '\\'))
    );
    let mut url = if relative {
        url::Url::parse(&format!("https:{v}")).ok()?
    } else {
        url::Url::parse(v).ok()?
    };
    if !matches!(url.scheme(), "http" | "https")
        || !is_plain_link_host(&url)
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return None;
    }
    url.set_fragment(None);
    let address = String::from(url);
    (address.len() <= MAX_HREF_BYTES).then_some(address)
}

impl Counts {
    /// Notes one image of the fetchable remote `address`: whether the address
    /// is in the list (it is added while there is room).
    fn list_remote(&mut self, address: String) -> bool {
        if let Some(&i) = self.remote_index.get(&address) {
            if let Some(source) = self.remote_listed.get_mut(i) {
                source.images = source.images.saturating_add(1);
            }
            return true;
        }
        let bytes = self.remote_listed_bytes.saturating_add(address.len());
        if self.remote_listed.len() >= MAX_REMOTE_PICTURES || bytes > MAX_REMOTE_SOURCE_BYTES {
            self.remote_over_limit = self.remote_over_limit.saturating_add(1);
            return false;
        }
        self.remote_listed_bytes = bytes;
        self.remote_index
            .insert(address.clone(), self.remote_listed.len());
        self.remote_listed.push(RemoteSource { address, images: 1 });
        true
    }

    /// Whether `bytes` more image bytes fit the message's total.
    fn bytes_fit(&self, context: &Context, bytes: usize) -> bool {
        self.embedded_bytes
            .checked_add(bytes)
            .is_some_and(|t| t <= context.max_images_total)
    }

    /// Counts one embedded image, when its bytes and pixels fit the totals.
    fn embed(&mut self, context: &Context, bytes: usize, pixels: u64) -> bool {
        let Some(total_pixels) = self.embedded_pixels.checked_add(pixels) else {
            return false;
        };
        if !self.bytes_fit(context, bytes) || total_pixels > context.max_pixels_total {
            return false;
        }
        self.embedded_bytes += bytes;
        self.embedded_pixels = total_pixels;
        true
    }
}

/// The image source to keep (`data:` URL), counting what is removed. Only the
/// first [`MAX_IMAGE_SOURCES`] are examined; `cid:` parts were judged once
/// before sanitising ([`judge_images`]), and the totals are checked before a
/// `data:` URL's header is read.
fn image_source(context: &Context, counts: &mut Counts, value: &str) -> Option<String> {
    if counts.sources >= MAX_IMAGE_SOURCES {
        counts.removed += 1;
        return None;
    }
    counts.sources += 1;
    let scheme = url::Url::parse(value).ok().map(|u| u.scheme().to_owned());
    let embedded = match scheme.as_deref() {
        Some("cid") => {
            match content_id_of(value).and_then(|id| context.images.get(&id.to_ascii_lowercase())) {
                Some(Verdict::Accepted { url, bytes, pixels }) => {
                    counts.embed(context, *bytes, *pixels).then(|| url.clone())
                }
                Some(Verdict::Refused) | None => None,
            }
        }
        Some("data") => decode_data_url(value, context.limits.max_image_bytes).and_then(|data| {
            let kind = raster_type(&data)?;
            if !counts.bytes_fit(context, data.len()) {
                return None;
            }
            let pixels = image::pixels(&data)?;
            counts
                .embed(context, data.len(), pixels)
                .then(|| data_url(kind, &data))
        }),
        _ if is_remote_source(value) => {
            if let Some(address) = remote_address(value) {
                if counts.list_remote(address.clone()) {
                    if let Some(Verdict::Accepted { url, bytes, pixels }) =
                        context.remote.get(&address)
                    {
                        if counts.embed(context, *bytes, *pixels) {
                            counts.remote_loaded += 1;
                            return Some(url.clone());
                        }
                    }
                }
            }
            counts.remote_blocked += 1;
            return None;
        }
        _ => None,
    };
    if embedded.is_none() {
        counts.removed += 1;
    }
    embedded
}

/// The Content-ID a `cid:` URL names (RFC 2392: percent-encoded, no angle
/// brackets).
pub(crate) fn content_id_of(value: &str) -> Option<String> {
    let rest = value.trim();
    let rest = rest
        .get(4..)
        .filter(|_| rest[..4].eq_ignore_ascii_case("cid:"))?;
    let decoded: Vec<u8> = percent_decode(rest.as_bytes())?;
    let id = String::from_utf8(decoded).ok()?;
    let id = id.trim().trim_start_matches('<').trim_end_matches('>');
    (!id.is_empty()).then(|| id.to_owned())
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
pub(crate) fn decode_data_url(value: &str, limit: usize) -> Option<Vec<u8>> {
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

/// The image type of a message part declared `declared` (lower case, as
/// [`crate::mime::content_type_of`] gives it) holding `data`, only when its
/// bytes are the raster type it claims (`image/jpg` and `image/pjpeg` count as
/// JPEG). A part that claims one type and holds another, or holds no raster
/// picture, is not a picture sent inside: it is neither shown nor listed and
/// stays an ordinary attachment.
pub(crate) fn claimed_raster(declared: &str, data: &[u8]) -> Option<&'static str> {
    let sniffed = raster_type(data)?;
    let declared = declared.trim();
    let same = match sniffed {
        "image/jpeg" => matches!(declared, "image/jpeg" | "image/jpg" | "image/pjpeg"),
        other => declared == other,
    };
    same.then_some(sniffed)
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
pub(crate) mod image;

#[path = "html_bound.rs"]
mod bound;

#[path = "html_filter.rs"]
mod filter;

#[cfg(test)]
#[path = "html_tests.rs"]
mod tests;
