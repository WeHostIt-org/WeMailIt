//! Conversation threading rules (pure functions; the store applies them).
//!
//! Messages of one account are grouped into conversations:
//!
//! 1. **By reference.** A message joins every conversation that contains a message
//!    whose `Message-ID` appears in its `References` or `In-Reply-To`, or that
//!    contains a message referencing its own `Message-ID` (a reply that arrived
//!    first). If several conversations match, they are merged. This works across
//!    folders, so a reply in *Sent* joins the thread in *INBOX*.
//! 2. **Subject fallback.** A message with no `References` and no `In-Reply-To` whose
//!    subject carries a reply or forward prefix (`Re:`, `Fwd:`, `AW:` …) joins the
//!    most recent conversation with the same [normalised subject](normalize_subject).
//! 3. Otherwise it starts a new conversation.
//!
//! Conversations are never split when messages are removed.

/// Prefixes treated as reply/forward markers (compared case-insensitively, followed
/// by `:`). Covers English, German, Nordic, Dutch, French, Italian, Spanish,
/// Portuguese and Polish clients.
const PREFIXES: &[&str] = &[
    "re", "fw", "fwd", "aw", "wg", "sv", "vs", "antw", "doorst", "tr", "rif", "r", "rv", "enc",
    "odp", "pd", "ynt", "ilt",
];

/// The normalised subject and whether a reply/forward prefix was removed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NormalizedSubject {
    /// Lower-case subject without prefixes, list tags and redundant whitespace.
    pub key: String,
    /// Whether a reply/forward prefix was stripped.
    pub had_prefix: bool,
}

/// Normalises a subject for threading: strips `Re:`/`Fwd:`-style prefixes (also
/// `Re[2]:` and `Re(2):`), mailing list tags like `[list]`, collapses whitespace and
/// lower-cases.
pub fn normalize_subject(subject: &str) -> NormalizedSubject {
    let mut s = subject.trim();
    let mut had_prefix = false;
    loop {
        let before = s;
        // Mailing-list tag: "[tag] ".
        if let Some(rest) = s.strip_prefix('[') {
            if let Some(end) = rest.find(']') {
                s = rest[end + 1..].trim_start();
            }
        }
        if let Some(rest) = strip_reply_prefix(s) {
            s = rest.trim_start();
            had_prefix = true;
        }
        if s == before {
            break;
        }
    }
    let key = s
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    NormalizedSubject { key, had_prefix }
}

fn strip_reply_prefix(s: &str) -> Option<&str> {
    let word_end = s
        .char_indices()
        .find(|(_, c)| !c.is_alphabetic())
        .map_or(s.len(), |(i, _)| i);
    let word = &s[..word_end];
    if word.is_empty() || !PREFIXES.iter().any(|p| p.eq_ignore_ascii_case(word)) {
        return None;
    }
    let mut rest = &s[word_end..];
    // Optional counter: "Re[2]:" or "Re(2):".
    for (open, close) in [('[', ']'), ('(', ')')] {
        if let Some(inner) = rest.strip_prefix(open) {
            if let Some(end) = inner.find(close) {
                if inner[..end].chars().all(|c| c.is_ascii_digit()) {
                    rest = &inner[end + 1..];
                }
            }
        }
    }
    let rest = rest.trim_start_matches(' ');
    rest.strip_prefix(':').or_else(|| rest.strip_prefix('：'))
}

/// Extracts message ids from a `References`/`In-Reply-To` style value: every
/// `<...>` token, without the angle brackets. If there are no brackets, the
/// whitespace-separated tokens that look like `local@domain` are used.
pub fn parse_message_ids(value: &str) -> Vec<String> {
    let mut ids = Vec::new();
    let mut rest = value;
    while let Some(start) = rest.find('<') {
        let after = &rest[start + 1..];
        let Some(end) = after.find('>') else { break };
        let id = clean_message_id(&after[..end]);
        if let Some(id) = id {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
        rest = &after[end + 1..];
    }
    if ids.is_empty() {
        for token in value.split_whitespace() {
            if token.contains('@') {
                if let Some(id) = clean_message_id(token) {
                    if !ids.contains(&id) {
                        ids.push(id);
                    }
                }
            }
        }
    }
    ids
}

/// Normalises one message id: trims whitespace and angle brackets. Returns `None` for
/// empty ids.
pub fn clean_message_id(raw: &str) -> Option<String> {
    let id: String = raw
        .trim()
        .trim_start_matches('<')
        .trim_end_matches('>')
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    (!id.is_empty()).then_some(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_reply_and_forward_prefixes() {
        let cases = [
            ("Re: Hello", "hello", true),
            ("RE: re: Fwd: Hello  world", "hello world", true),
            ("AW: WG: Angebot", "angebot", true),
            ("Re[2]: Status", "status", true),
            ("Re(3): Status", "status", true),
            ("[dev-list] Re: [dev-list] Patch", "patch", true),
            ("[dev-list] Patch", "patch", false),
            ("Hello", "hello", false),
            ("Regarding: plans", "regarding: plans", false),
            ("Re:", "", true),
            ("", "", false),
            ("Réunion", "réunion", false),
        ];
        for (input, key, had) in cases {
            let n = normalize_subject(input);
            assert_eq!(n.key, key, "{input:?}");
            assert_eq!(n.had_prefix, had, "{input:?}");
        }
    }

    #[test]
    fn parses_message_ids() {
        assert_eq!(
            parse_message_ids("<a@x> <b@y>\r\n <a@x>"),
            vec!["a@x".to_owned(), "b@y".to_owned()]
        );
        assert_eq!(parse_message_ids("c@z"), vec!["c@z".to_owned()]);
        assert_eq!(parse_message_ids(""), Vec::<String>::new());
        assert_eq!(parse_message_ids("<>"), Vec::<String>::new());
        assert_eq!(clean_message_id(" <x@y> "), Some("x@y".to_owned()));
    }
}
