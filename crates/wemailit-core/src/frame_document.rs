//! The mail frame document: how a message is shown in the reading pane's
//! sandboxed frame, shared by the server (`GET /mail/messages/{id}/html`,
//! `crates/wemailit-server/src/api/mail_html.rs`) and the desktop app (its mail
//! frame scheme, `apps/desktop/src-tauri/src/mail_frame.rs`), so both send the
//! same document with the same headers.
//!
//! A complete HTML document: a fixed head (character set, `no-referrer`, the
//! fixed style sheet [`FRAME_STYLE`]) and a body that is either the sanitised
//! HTML ([`crate::OwnerHandle::render_html`]) or, when the message has no HTML or
//! it cannot be shown safely, the plain text, escaped, with a short notice
//! ([`text_document`]). The raw HTML is never sent.
//!
//! The headers: [`FRAME_HEADERS`] and the content policy [`frame_csp`] (the
//! server allows its own origin to frame the document; the desktop app names the
//! app window's origin, [`frame_csp_for`]).

use std::sync::LazyLock;

use base64::Engine as _;

use crate::{frame_dark, HtmlProblem};

/// The page a frame document is: the reader's theme, not the sender's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Page {
    /// White, as most HTML mail is designed for.
    #[default]
    Light,
    /// The app's dark theme; the mail's own colours are changed to stay
    /// readable on it (`frame_dark`).
    Dark,
}

impl Page {
    /// [`Page::Dark`] when `dark`.
    #[must_use]
    pub fn dark_if(dark: bool) -> Self {
        if dark {
            Self::Dark
        } else {
            Self::Light
        }
    }
}

/// The frame document's only style sheet, the same for both pages (so the
/// policy names one hash): a light page, or a dark one when the document has
/// the class `wm-dark` ([`Page::Dark`]); readable type, images and tables kept within the width,
/// blocked images shown as a dashed outline with their `alt` text, links whose
/// address was removed shown as plain text, and a
/// visible focus ring for keyboard use. Element and attribute selectors plus
/// `wm-` classes of the document's own; mail cannot carry `class`
/// attributes, so it cannot use them.
pub const FRAME_STYLE: &str = "\
:root{color-scheme:light}\
html{background:#ffffff;color:#1d2125}\
body{margin:0;padding:16px;font:14px/1.5 system-ui,-apple-system,\"Segoe UI\",Roboto,\
\"Helvetica Neue\",Arial,sans-serif;overflow-wrap:break-word}\
img{max-width:100%;height:auto}\
img:not([src]){display:inline-block;min-width:24px;min-height:24px;\
outline:1px dashed #8a949e;outline-offset:-1px;color:#5b6570;font-size:12px}\
table{max-width:100%}\
pre{white-space:pre-wrap}\
a{color:#0a6c94}\
a:not([href]){color:inherit;text-decoration:none}\
a:focus-visible{outline:2px solid #0a6c94;outline-offset:2px}\
.wm-notice{margin:0 0 12px;color:#5b6570;font-size:13px}\
.wm-text{margin:0;font:inherit;white-space:pre-wrap}\
.wm-dark{color-scheme:dark;background:#171b1f;color:#f3f5f7}\
.wm-dark a[href]{color:#00cbea}\
.wm-dark a:focus-visible{outline-color:#00cbea}\
.wm-dark mark{background:#352a12;color:inherit}\
.wm-dark img:not([src]){outline-color:#aab4bf;color:#f3f5f7}\
.wm-dark .wm-notice{color:#c3ccd5}";

/// The headers of every frame document (besides the content policy), in the
/// order they are set: `(name, value)`, names in lower case.
pub const FRAME_HEADERS: [(&str, &str); 7] = [
    ("content-type", "text/html; charset=utf-8"),
    ("x-content-type-options", "nosniff"),
    ("cache-control", "no-store"),
    ("referrer-policy", "no-referrer"),
    ("cross-origin-resource-policy", "same-origin"),
    ("accept-ranges", "none"),
    // Nothing in the document may make the browser resolve names ahead of use.
    ("x-dns-prefetch-control", "off"),
];

/// The frame document's content policy with `ancestors` as the only
/// `frame-ancestors` source (`'self'` on the server):
///
/// - `default-src 'none'`: nothing is loaded, no script, no font, no frame, no
///   connection;
/// - `img-src data:`: only the embedded images;
/// - `style-src 'sha256-…'` (only [`FRAME_STYLE`]) and `style-src-attr
///   'unsafe-inline'` (the sanitised `style` attributes);
/// - `base-uri 'none'`, `form-action 'none'`;
/// - `frame-ancestors <ancestors>`: only the app may frame it;
/// - `sandbox allow-popups allow-popups-to-escape-sandbox`: the same sandbox as
///   the frame's attribute, also when the document is opened on its own.
///
/// `ancestors` must be a single CSP source expression (no spaces, `;` or `,`);
/// anything else becomes `'none'`.
pub fn frame_csp_for(ancestors: &str) -> String {
    static HASH: LazyLock<String> = LazyLock::new(|| {
        let hash = ring::digest::digest(&ring::digest::SHA256, FRAME_STYLE.as_bytes());
        base64::engine::general_purpose::STANDARD.encode(hash.as_ref())
    });
    let ancestors = if ancestors.is_empty()
        || ancestors
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || matches!(c, ';' | ','))
    {
        "'none'"
    } else {
        ancestors
    };
    let hash = &*HASH;
    format!(
        "default-src 'none'; img-src data:; style-src 'sha256-{hash}'; \
         style-src-attr 'unsafe-inline'; base-uri 'none'; form-action 'none'; \
         frame-ancestors {ancestors}; sandbox allow-popups allow-popups-to-escape-sandbox"
    )
}

/// The server's policy: [`frame_csp_for`] `'self'`.
pub fn frame_csp() -> &'static str {
    static CSP: LazyLock<String> = LazyLock::new(|| frame_csp_for("'self'"));
    &CSP
}

/// Text escaped for an HTML text node or a double-quoted attribute.
pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + text.len() / 8);
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            // NUL is not allowed in HTML text.
            '\0' => out.push('\u{FFFD}'),
            c => out.push(c),
        }
    }
    out
}

/// A complete frame document around `body`, which must be sanitised HTML or
/// escaped text. On [`Page::Dark`] the body's colours are changed for it; a body
/// whose colours cannot be read is shown on the light page.
pub fn document(body: &str, page: Page) -> String {
    let dark = match page {
        Page::Light => None,
        Page::Dark => frame_dark::darken(body),
    };
    let (root, body) = match &dark {
        Some(dark) => ("<html class=\"wm-dark\">", dark.as_str()),
        None => ("<html>", body),
    };
    format!(
        "<!DOCTYPE html>{root}<head><meta charset=\"utf-8\">\
         <meta name=\"referrer\" content=\"no-referrer\">\
         <style>{FRAME_STYLE}</style></head><body>{body}</body></html>"
    )
}

/// A frame document showing only `notice` (a fixed text, escaped here).
pub fn notice_document(notice: &str, page: Page) -> String {
    document(
        &format!("<p class=\"wm-notice\">{}</p>", escape(notice)),
        page,
    )
}

/// The text shown instead of the HTML, with a notice saying why.
pub fn text_document(notice: Option<&str>, text: Option<&str>, page: Page) -> String {
    let mut body = String::new();
    if let Some(n) = notice {
        body.push_str("<p class=\"wm-notice\">");
        body.push_str(&escape(n));
        body.push_str("</p>");
    }
    match text {
        Some(t) => {
            body.push_str("<pre class=\"wm-text\">");
            body.push_str(&escape(t));
            body.push_str("</pre>");
        }
        None => body.push_str("<p class=\"wm-notice\">This message has no text.</p>"),
    }
    document(&body, page)
}

/// Why the HTML is not shown, for people.
pub fn problem_notice(problem: HtmlProblem) -> &'static str {
    match problem {
        HtmlProblem::TooLarge => {
            "This message's formatting is too large to show safely. Showing its text."
        }
        HtmlProblem::TooComplex => {
            "This message's formatting is too complex to show safely. Showing its text."
        }
        HtmlProblem::TimedOut => {
            "This message's formatting took too long to prepare. Showing its text."
        }
        HtmlProblem::Unsafe => {
            "This message's formatting could not be shown safely. Showing its text."
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_is_escaped_and_never_markup() {
        let doc = text_document(
            Some("<b>"),
            Some("<script>alert(1)</script> & \"x\" 'y'\0"),
            Page::Light,
        );
        assert!(!doc.contains("<script"), "{doc}");
        assert!(doc.contains(
            "&lt;script&gt;alert(1)&lt;/script&gt; &amp; &quot;x&quot; &#39;y&#39;\u{FFFD}"
        ));
        assert!(doc.contains("<p class=\"wm-notice\">&lt;b&gt;</p>"));
        assert!(text_document(None, None, Page::Light).contains("This message has no text."));
        assert!(
            notice_document("<i>", Page::Light).contains("<p class=\"wm-notice\">&lt;i&gt;</p>")
        );
    }

    #[test]
    fn the_policy_allows_exactly_the_fixed_style_sheet() {
        let csp = frame_csp();
        assert!(csp.starts_with("default-src 'none'; img-src data:; style-src 'sha256-"));
        assert!(csp.contains("frame-ancestors 'self';"));
        assert!(csp.ends_with("sandbox allow-popups allow-popups-to-escape-sandbox"));
        assert!(!csp.contains("script-src"));
        assert!(!csp.contains("allow-scripts") && !csp.contains("allow-same-origin"));
        // The hash is of the exact text inside <style>.
        let doc = document("", Page::Light);
        let inner = doc
            .split("<style>")
            .nth(1)
            .and_then(|s| s.split("</style>").next())
            .unwrap();
        assert_eq!(inner, FRAME_STYLE);
        assert!(!FRAME_STYLE.contains("</"));
    }

    #[test]
    fn the_dark_page_is_the_same_document_with_a_class() {
        let light = text_document(Some("Why"), Some("a < b"), Page::Light);
        let dark = text_document(Some("Why"), Some("a < b"), Page::Dark);
        assert_eq!(dark.replace("<html class=\"wm-dark\">", "<html>"), light);
        assert_ne!(dark, light);
        // The colours the mail's are made for are the style sheet's.
        let sheet = |rule: String| assert!(FRAME_STYLE.contains(&rule), "{rule}");
        sheet(format!(
            "html{{background:{};color:{}}}",
            frame_dark::LIGHT_PAGE.hex(),
            frame_dark::LIGHT_TEXT.hex()
        ));
        sheet(format!("}}a{{color:{}}}", frame_dark::LIGHT_LINK.hex()));
        sheet(format!(
            ".wm-dark{{color-scheme:dark;background:{};color:{}}}",
            frame_dark::PAGE.hex(),
            frame_dark::TEXT.hex()
        ));
        sheet(format!(
            ".wm-dark a[href]{{color:{}}}",
            frame_dark::LINK.hex()
        ));
    }

    #[test]
    fn a_body_whose_colours_cannot_be_read_stays_light() {
        assert_eq!(
            document("<p class=x>Hi</p>", Page::Dark),
            document("<p class=x>Hi</p>", Page::Light)
        );
    }

    #[test]
    fn the_ancestor_is_one_source_or_none() {
        let csp = frame_csp_for("http://tauri.localhost");
        assert!(csp.contains("; frame-ancestors http://tauri.localhost; sandbox "));
        assert_eq!(csp.replace("http://tauri.localhost", "'self'"), frame_csp());
        for bad in ["", "a b", "a;script-src *", "a,b", "a\nb"] {
            assert!(
                frame_csp_for(bad).contains("frame-ancestors 'none';"),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn the_headers_never_allow_sniffing_or_caching() {
        let get = |n: &str| FRAME_HEADERS.iter().find(|(k, _)| *k == n).map(|(_, v)| *v);
        assert_eq!(get("content-type"), Some("text/html; charset=utf-8"));
        assert_eq!(get("x-content-type-options"), Some("nosniff"));
        assert_eq!(get("cache-control"), Some("no-store"));
        for (name, _) in FRAME_HEADERS {
            assert_eq!(name, name.to_ascii_lowercase());
        }
    }
}
