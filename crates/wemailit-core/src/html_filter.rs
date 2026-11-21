//! A token-level pre-filter, run once before the bounded run and `ammonia`:
//! the HTML tokenizer reads the message and the filter writes it out again with
//! only the attributes the sanitiser could keep, each value at most as long as
//! the sanitiser would accept, and at most [`MAX_KEPT_ATTRIBUTES`] per tag.
//!
//! Why: the tree builder copies an element's whole attribute list each time it
//! recreates a formatting element, and compares (copying and sorting) the
//! attribute lists of formatting elements with each other. The bounded run
//! ([`super::bound`]) charges for that, but it is a model of `ammonia`'s
//! memory; this filter makes sure, independently of that model, that the tree
//! builder never sees a large attribute list at all, so one copy of an element
//! costs at most a few hundred bytes of `ammonia`'s document.
//!
//! # Why it cannot be bypassed
//!
//! The only `<` characters in the output start tags this filter wrote, with
//! the filtered attribute list: text is written with `&`, `<` and `>` escaped,
//! attribute values with `&`, `"`, `<` and `>` escaped, and comments, doctypes,
//! processing instructions and CDATA sections (which this tokenizer reads as
//! bogus comments) are dropped. So whatever state the next parser's tokenizer
//! is in, it cannot find a tag here that is not one of those: this does not
//! depend on the filter's tokenizer reading the input as the tree builder
//! would.
//!
//! For fidelity, the tokenizer still switches to raw text, RCDATA, script data
//! or plaintext after the start tags that make the HTML tree builder do so
//! (`style`, `script`, `title`, `textarea`, `xmp`, `iframe`, `noembed`,
//! `noframes`, `noscript`, `plaintext`), whatever the namespace, so that an
//! unclosed `<!--` inside a `<style>` block does not swallow the rest of the
//! message as a comment. In the HTML namespace that is what the next parser
//! does too, and all of these elements are removed with their content by the
//! sanitiser; in foreign content (`<svg><style>`), where the next parser reads
//! markup, it reads escaped text instead, which can only remove markup.
//!
//! Attributes that change how the tree is built are kept where they matter:
//! `color`, `face` and `size` on `font` (they end foreign content) are on the
//! allow-list anyway, and `encoding` on `annotation-xml` is kept. `image` is
//! read as `img` by the tree builder, so it keeps `img`'s attributes.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::time::Instant;

use html5ever::tendril::StrTendril;
use html5ever::tokenizer::states::RawKind;
use html5ever::tokenizer::{
    BufferQueue, TagKind, Token, TokenSink, TokenSinkResult, Tokenizer, TokenizerOpts,
};

use super::{tag_attributes, GENERIC_ATTRIBUTES, MAX_STYLE_BYTES, TAGS};

/// Most attributes written for one tag (the longest allow-list, `td`, has 13).
pub(super) const MAX_KEPT_ATTRIBUTES: usize = 16;

/// Longest attribute value kept, except an image's `src` (an embedded image
/// is a long `data:` URL, judged by the image limits) and `style`
/// ([`MAX_STYLE_BYTES`]). The sanitiser refuses longer values of every other
/// attribute it keeps (links at four times `MAX_HREF_BYTES`, text at 1000
/// characters, the rest are short).
pub(super) const MAX_VALUE_BYTES: usize = 8192;

/// Bytes fed to the tokenizer between two looks at the clock.
const CHUNK: usize = 512;

/// The allow-list as the filter needs it.
struct Allowed {
    tags: HashSet<&'static str>,
    generic: HashSet<&'static str>,
    per_tag: HashMap<&'static str, HashSet<&'static str>>,
}

impl Allowed {
    fn new() -> Self {
        Self {
            tags: TAGS.iter().copied().collect(),
            generic: GENERIC_ATTRIBUTES.iter().copied().collect(),
            per_tag: tag_attributes(),
        }
    }

    /// Whether `attribute` may stay on `tag`, and how long its value may be.
    fn limit(&self, tag: &str, attribute: &str) -> Option<usize> {
        let tag = if tag == "image" { "img" } else { tag };
        if tag == "annotation-xml" {
            return (attribute == "encoding").then_some(MAX_VALUE_BYTES);
        }
        if !self.tags.contains(tag) {
            return None;
        }
        let allowed = self.generic.contains(attribute)
            || self.per_tag.get(tag).is_some_and(|a| a.contains(attribute));
        if !allowed {
            return None;
        }
        Some(match (tag, attribute) {
            ("img", "src") => usize::MAX,
            (_, "style") => MAX_STYLE_BYTES,
            _ => MAX_VALUE_BYTES,
        })
    }
}

/// The filtering token sink.
struct Filter {
    allowed: Allowed,
    out: RefCell<String>,
    /// Attributes left out.
    dropped: Cell<usize>,
}

fn escape_text(out: &mut String, text: &str) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            c => out.push(c),
        }
    }
}

fn escape_value(out: &mut String, value: &str) {
    for c in value.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '"' => out.push_str("&quot;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            c => out.push(c),
        }
    }
}

impl TokenSink for Filter {
    type Handle = ();

    fn process_token(&self, token: Token, _line: u64) -> TokenSinkResult<()> {
        let mut out = self.out.borrow_mut();
        match token {
            Token::TagToken(tag) => {
                let name: &str = &tag.name;
                match tag.kind {
                    TagKind::StartTag => {
                        out.push('<');
                        out.push_str(name);
                        let mut kept = 0;
                        for attr in &tag.attrs {
                            let local: &str = &attr.name.local;
                            let fits = attr.name.prefix.is_none()
                                && kept < MAX_KEPT_ATTRIBUTES
                                && self
                                    .allowed
                                    .limit(name, local)
                                    .is_some_and(|max| attr.value.len() <= max);
                            if !fits {
                                self.dropped.set(self.dropped.get() + 1);
                                continue;
                            }
                            kept += 1;
                            out.push(' ');
                            out.push_str(local);
                            out.push_str("=\"");
                            escape_value(&mut out, &attr.value);
                            out.push('"');
                        }
                        if tag.self_closing {
                            out.push('/');
                        }
                        out.push('>');
                        return match name {
                            "title" | "textarea" => TokenSinkResult::RawData(RawKind::Rcdata),
                            "style" | "xmp" | "iframe" | "noembed" | "noframes" | "noscript" => {
                                TokenSinkResult::RawData(RawKind::Rawtext)
                            }
                            "script" => TokenSinkResult::RawData(RawKind::ScriptData),
                            "plaintext" => TokenSinkResult::Plaintext,
                            _ => TokenSinkResult::Continue,
                        };
                    }
                    TagKind::EndTag => {
                        out.push_str("</");
                        out.push_str(name);
                        out.push('>');
                    }
                }
            }
            Token::CharacterTokens(text) => escape_text(&mut out, &text),
            Token::NullCharacterToken => out.push('\0'),
            // Comments (also bogus ones: `<?…>`, `<![CDATA[…`), doctypes,
            // the end and parse errors write nothing.
            Token::CommentToken(_)
            | Token::DoctypeToken(_)
            | Token::EOFToken
            | Token::ParseError(_) => {}
        }
        TokenSinkResult::Continue
    }
}

/// What the filter wrote.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Filtered {
    pub html: String,
    /// Attributes left out.
    pub dropped: usize,
}

/// Filters `html`; `None` once `deadline` has passed (checked between chunks).
pub(super) fn run(html: &str, deadline: Instant) -> Option<Filtered> {
    let tokenizer = Tokenizer::new(
        Filter {
            allowed: Allowed::new(),
            out: RefCell::new(String::with_capacity(html.len())),
            dropped: Cell::new(0),
        },
        TokenizerOpts::default(),
    );
    let queue = BufferQueue::default();
    let mut rest = html;
    while !rest.is_empty() {
        let mut end = rest.len().min(CHUNK);
        while !rest.is_char_boundary(end) {
            end += 1;
        }
        let (chunk, tail) = rest.split_at(end);
        rest = tail;
        queue.push_back(StrTendril::from(chunk));
        // The sink never asks the tokenizer to pause for a script, so one
        // feed consumes the chunk.
        let _ = tokenizer.feed(&queue);
        if Instant::now() >= deadline {
            return None;
        }
    }
    tokenizer.end();
    Some(Filtered {
        html: tokenizer.sink.out.take(),
        dropped: tokenizer.sink.dropped.get(),
    })
}
