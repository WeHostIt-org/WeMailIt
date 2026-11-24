//! Apply To Mail Already Here (`design/mockups/filters.html`, views 2 and 5):
//! one filter rule carried out once, now, on the mail already in the
//! account's Inbox.
//!
//! The mail server's filters only see new mail. For mail already here,
//! WeMailIt checks the rule's conditions itself, on the messages it has
//! stored for Inbox ([`OwnerHandle::apply_filter_rule`](crate::OwnerHandle::apply_filter_rule)),
//! and then uses the mail window's own actions: [`OwnerHandle::set_flags`](crate::OwnerHandle::set_flags)
//! for Mark Read and Flag, [`OwnerHandle::move_messages`](crate::OwnerHandle::move_messages)
//! for Move To Folder and Delete (Move To Trash). So:
//!
//! - **Bounded.** At most [`SCAN_LIMIT`] stored messages are looked at (the
//!   newest), and at most [`crate::EngineLimits::max_action_messages`] (1000)
//!   are changed in one go, the newest matching first; the rest are counted in
//!   [`RuleApplication::remaining`].
//! - **The move first.** The target folder (or Trash) is found before
//!   anything is looked at; the move is made first, and fails only when
//!   nothing changed; then the flags are set on the moved copies. A failure
//!   after the move is counted ([`RuleApplication::partly_changed`]), never
//!   an error after something changed.
//! - **Nothing is deleted.** Delete is a move to Trash, as in the mail window.
//! - **Nothing is sent.** Forward To is never applied to mail already here,
//!   and Copy To Folder is not either (the mail window has no copy); both are
//!   listed in [`RuleApplication::not_applied`].
//! - **Only what WeMailIt can check here.** From, To Or Cc, Subject, Size and
//!   Has An Attachment are checked on the stored messages; A Header (such as
//!   `List-Id`) is not stored, so a rule with one is refused
//!   ([`ApplyOutcome::CannotCheck`]) before anything changes. Has An
//!   Attachment uses the message structure the mail list shows (the paper
//!   clip), which can differ a little from the mail server's `mime` test.
//!
//! Text is compared as the server's default Sieve comparator does
//! (`i;ascii-casemap`: upper and lower case of ASCII letters are the same),
//! Matches Pattern with `*` and `?` and `\` as in Sieve's `:matches`. Sizes
//! use Sieve's `K` and `M` (1024 and 1024² bytes), and `:over` / `:under` are
//! strict.
//!
//! **The cost is bounded.** The rule is compiled once ([`Matcher`]); every
//! text compared (one address, a subject) is cut to its first
//! [`MAX_COMPARE_CHARS`] characters; Contains and Matches Pattern search in
//! time linear in the text (a bit-parallel search per `*`-free piece, never
//! backtracking), so one comparison costs at most about
//! `MAX_COMPARE_CHARS × value length / 64` steps. The whole check runs off the
//! async workers and stops after [`SCAN_TIME`] (the engine then answers busy
//! and changes nothing); one check per owner and [`SCANS_ENGINE_WIDE`] in the
//! whole engine run at once.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::model::{FlagChange, FolderId, MessageId};
use crate::sieve::{Action, Condition, MatchKind, Rule, SizeOp, SizeUnit, TextOp};

/// The most stored messages of the folder looked at, newest first.
pub const SCAN_LIMIT: u32 = 50_000;

/// The most characters of one text that are compared (an address, a
/// subject): a longer one is compared by its first this many characters.
pub const MAX_COMPARE_CHARS: usize = 1000;

/// The longest the check of the stored messages may take; past it nothing
/// is changed and the engine answers busy.
pub const SCAN_TIME: Duration = Duration::from_secs(10);

/// Checks (counting or applying) running at once in the whole engine; one
/// per owner.
pub const SCANS_ENGINE_WIDE: usize = 4;

/// Whether to count only or to carry the rule out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApplyMode {
    /// Count the matching messages; change nothing.
    Count,
    /// Change the matching messages (at most the cap).
    Apply,
}

/// What [`OwnerHandle::apply_filter_rule`](crate::OwnerHandle::apply_filter_rule)
/// found or did.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct RuleApplication {
    /// The folder looked at (the account's Inbox).
    pub folder: FolderId,
    /// Its name.
    pub folder_name: String,
    /// What happened.
    pub outcome: ApplyOutcome,
    /// Messages stored for the folder.
    pub total: u32,
    /// Messages looked at (at most [`SCAN_LIMIT`]).
    pub scanned: u32,
    /// Messages that match the rule.
    pub matched: u32,
    /// Messages changed ([`ApplyOutcome::Applied`] only).
    pub changed: u32,
    /// Messages the mail server did not change, or whose change is not
    /// known (cut off).
    pub failed: u32,
    /// Matching messages over the cap, left as they are this time.
    pub remaining: u32,
    /// Messages the rule was carried out on only in part: moved, but
    /// their flags (Mark Read, Flag) could not be set, or are not known to be
    /// (the mail server refused or the connection was cut off after the move,
    /// or it did not say where the moved copy went). Also counted in
    /// [`Self::failed`].
    pub partly_changed: u32,
    /// The most messages changed in one go.
    pub cap: u32,
    /// Actions of the rule that are never applied to mail already here.
    pub not_applied: Vec<NotApplied>,
}

/// The outcome of [`RuleApplication`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ApplyOutcome {
    /// Counted; nothing changed.
    Counted,
    /// Carried out.
    Applied,
    /// The rule checks a header WeMailIt does not store (A Header): nothing
    /// was looked at or changed.
    CannotCheck {
        /// The header's name, as in the rule.
        header: String,
    },
    /// The rule only forwards or copies: nothing it does applies to mail
    /// already here.
    NothingToApply,
    /// The rule moves to a folder the account does not have (Folder
    /// Missing), or deletes and the account has no Trash: nothing was looked
    /// at or changed.
    FolderMissing {
        /// The folder's name, as in the rule (for Delete, the Trash folder
        /// the rule names).
        folder: String,
    },
}

/// An action never applied to mail already here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NotApplied {
    /// Forward To: old mail is never sent anywhere.
    ForwardTo,
    /// Copy To Folder: the mail window has no copy action.
    CopyTo,
}

/// Where a rule moves matching messages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum MoveWhere {
    /// A folder, by its full decoded name.
    Folder(String),
    /// The account's Trash (Delete).
    Trash,
}

/// What a rule does to mail already here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Plan {
    /// Flags to set.
    pub(crate) flags: FlagChange,
    /// The move, if any.
    pub(crate) target: Option<MoveWhere>,
    /// What is left out.
    pub(crate) not_applied: Vec<NotApplied>,
}

impl Plan {
    /// Whether nothing would change.
    pub(crate) fn is_empty(&self) -> bool {
        self.flags.seen.is_none() && self.flags.flagged.is_none() && self.target.is_none()
    }
}

/// The plan for `rule`: Mark Read and Flag as flags, Move To Folder or
/// Delete as the move; Forward To and Copy To Folder left out.
pub(crate) fn plan(rule: &Rule) -> Plan {
    let mut plan = Plan {
        flags: FlagChange::default(),
        target: None,
        not_applied: Vec::new(),
    };
    for action in &rule.actions {
        match action {
            Action::MarkRead => plan.flags.seen = Some(true),
            Action::Flag => plan.flags.flagged = Some(true),
            Action::MoveTo { folder } => plan.target = Some(MoveWhere::Folder(folder.clone())),
            Action::MoveToTrash { .. } => plan.target = Some(MoveWhere::Trash),
            Action::ForwardTo { .. } | Action::CopyTo { .. } => {}
        }
    }
    plan.not_applied = plan_left(&rule.actions);
    plan
}

/// The actions left out, each once, Forward To first.
fn plan_left(actions: &[Action]) -> Vec<NotApplied> {
    let mut out = Vec::new();
    if actions
        .iter()
        .any(|a| matches!(a, Action::ForwardTo { .. }))
    {
        out.push(NotApplied::ForwardTo);
    }
    if actions.iter().any(|a| matches!(a, Action::CopyTo { .. })) {
        out.push(NotApplied::CopyTo);
    }
    out
}

/// The first A Header condition's header name: WeMailIt does not store other
/// headers, so such a rule cannot be checked here.
pub(crate) fn unchecked_header(rule: &Rule) -> Option<&str> {
    rule.conditions.iter().find_map(|c| match c {
        Condition::Header { header, .. } => Some(header.as_str()),
        _ => None,
    })
}

/// What the check looks at of one stored message: only the columns a rule
/// can test ([`crate::store::Store::apply_candidates`]).
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)] // one per stored column a rule tests
pub(crate) struct Candidate {
    /// The stored message.
    pub(crate) id: MessageId,
    /// `\Seen`.
    pub(crate) seen: bool,
    /// `\Flagged`.
    pub(crate) flagged: bool,
    /// `\Deleted` (such messages are left out).
    pub(crate) deleted: bool,
    /// The subject, if the message has one.
    pub(crate) subject: Option<String>,
    /// The From addresses.
    pub(crate) from: Vec<String>,
    /// The To and Cc addresses.
    pub(crate) to_cc: Vec<String>,
    /// The size in bytes.
    pub(crate) size: u32,
    /// Whether the mail list shows the paper clip.
    pub(crate) has_attachments: bool,
}

/// What [`scan`] found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Scan {
    /// Every candidate was checked: the indexes of the matching ones, in
    /// order.
    Done(Vec<usize>),
    /// The deadline passed after this many candidates.
    TimedOut(usize),
}

/// How many candidates are checked between two looks at the clock.
const CLOCK_EVERY: usize = 64;

/// Checks `candidates` (`\Deleted` ones never match) against `matcher`, until
/// `deadline`. CPU-bound: runs on a blocking thread.
pub(crate) fn scan(matcher: &Matcher, candidates: &[Candidate], deadline: Instant) -> Scan {
    let mut out = Vec::new();
    for (i, c) in candidates.iter().enumerate() {
        if i % CLOCK_EVERY == 0 && Instant::now() >= deadline {
            return Scan::TimedOut(i);
        }
        if !c.deleted && matcher.matches(c) {
            out.push(i);
        }
    }
    Scan::Done(out)
}

/// A rule's conditions, compiled once: folded values, patterns cut into
/// searchable pieces.
#[derive(Debug, Clone)]
pub(crate) struct Matcher {
    kind: MatchKind,
    tests: Vec<Test>,
}

#[derive(Debug, Clone)]
enum Test {
    From(Text),
    ToOrCc(Text),
    Subject(Text),
    Size {
        op: SizeOp,
        limit: u64,
    },
    HasAttachment,
    /// A Header: never matches here (the caller refuses such rules first).
    Never,
}

#[derive(Debug, Clone)]
enum Text {
    Contains(Segment),
    Is(Vec<char>),
    BeginsWith(Vec<char>),
    EndsWith(Vec<char>),
    Matches(Glob),
}

impl Matcher {
    /// Compiles `rule`'s conditions.
    pub(crate) fn new(rule: &Rule) -> Self {
        let tests = rule
            .conditions
            .iter()
            .map(|c| match c {
                Condition::From { op, value } => Test::From(Text::new(*op, value)),
                Condition::ToOrCc { op, value } => Test::ToOrCc(Text::new(*op, value)),
                Condition::Subject { op, value } => Test::Subject(Text::new(*op, value)),
                Condition::Header { .. } => Test::Never,
                Condition::Size { op, amount, unit } => {
                    let factor: u64 = match unit {
                        SizeUnit::Kb => 1024,
                        SizeUnit::Mb => 1024 * 1024,
                    };
                    Test::Size {
                        op: *op,
                        limit: u64::from(*amount).saturating_mul(factor),
                    }
                }
                Condition::HasAttachment => Test::HasAttachment,
            })
            .collect();
        Self {
            kind: rule.match_kind,
            tests,
        }
    }

    /// Whether `c` matches.
    pub(crate) fn matches(&self, c: &Candidate) -> bool {
        let mut hay = Vec::with_capacity(64);
        let mut results = self.tests.iter().map(|t| t.check(c, &mut hay));
        match self.kind {
            MatchKind::All => results.all(|r| r),
            MatchKind::Any => results.any(|r| r),
        }
    }
}

impl Test {
    fn check(&self, c: &Candidate, hay: &mut Vec<char>) -> bool {
        match self {
            Self::From(t) => c.from.iter().any(|a| t.test(a, hay)),
            Self::ToOrCc(t) => c.to_cc.iter().any(|a| t.test(a, hay)),
            // A message without a subject has no Subject header: no test on
            // it matches, as in Sieve.
            Self::Subject(t) => c.subject.as_deref().is_some_and(|s| t.test(s, hay)),
            Self::Size { op, limit } => {
                let size = u64::from(c.size);
                match op {
                    SizeOp::LargerThan => size > *limit,
                    SizeOp::SmallerThan => size < *limit,
                }
            }
            Self::HasAttachment => c.has_attachments,
            Self::Never => false,
        }
    }
}

/// Sieve's `i;ascii-casemap`: ASCII letters folded, everything else as is.
fn fold(s: &str) -> Vec<char> {
    s.chars().map(|c| c.to_ascii_lowercase()).collect()
}

/// `s` folded into `out`, cut to [`MAX_COMPARE_CHARS`] characters.
fn fold_into(s: &str, out: &mut Vec<char>) {
    out.clear();
    out.extend(
        s.chars()
            .take(MAX_COMPARE_CHARS)
            .map(|c| c.to_ascii_lowercase()),
    );
}

impl Text {
    fn new(op: TextOp, value: &str) -> Self {
        let needle = fold(value);
        match op {
            TextOp::Contains => Self::Contains(Segment::new(
                &needle.iter().map(|c| Some(*c)).collect::<Vec<_>>(),
            )),
            TextOp::Is => Self::Is(needle),
            TextOp::BeginsWith => Self::BeginsWith(needle),
            TextOp::EndsWith => Self::EndsWith(needle),
            TextOp::MatchesPattern => Self::Matches(Glob::new(&needle)),
        }
    }

    /// The test on `text` (folded and cut into `hay`).
    fn test(&self, text: &str, hay: &mut Vec<char>) -> bool {
        fold_into(text, hay);
        match self {
            Self::Contains(needle) => needle.find(hay, 0, hay.len()).is_some(),
            Self::Is(needle) => hay == needle,
            Self::BeginsWith(needle) => hay.starts_with(needle),
            Self::EndsWith(needle) => hay.ends_with(needle),
            Self::Matches(glob) => glob.matches(hay),
        }
    }
}

/// A run of a pattern without `*`: characters and `?` (`None`), searched
/// bit-parallel (shift-and), so a search is linear in the text.
#[derive(Debug, Clone)]
struct Segment {
    /// The pieces, for comparing at a fixed place.
    pieces: Vec<Option<char>>,
    /// For each character in the segment: the places it (or `?`) may take,
    /// one bit per place.
    masks: HashMap<char, Vec<u64>>,
    /// The places of `?` alone (any other character).
    any: Vec<u64>,
}

impl Segment {
    fn new(pieces: &[Option<char>]) -> Self {
        let words = pieces.len().div_ceil(64).max(1);
        let mut any = vec![0u64; words];
        for (i, p) in pieces.iter().enumerate() {
            if p.is_none() {
                any[i / 64] |= 1 << (i % 64);
            }
        }
        let mut masks: HashMap<char, Vec<u64>> = HashMap::new();
        for (i, p) in pieces.iter().enumerate() {
            if let Some(c) = p {
                masks.entry(*c).or_insert_with(|| any.clone())[i / 64] |= 1 << (i % 64);
            }
        }
        Self {
            pieces: pieces.to_vec(),
            masks,
            any,
        }
    }

    fn len(&self) -> usize {
        self.pieces.len()
    }

    /// Whether the segment matches `text` at `at` exactly.
    fn matches_at(&self, text: &[char], at: usize) -> bool {
        text.get(at..at + self.len()).is_some_and(|t| {
            self.pieces
                .iter()
                .zip(t)
                .all(|(p, c)| p.is_none_or(|p| p == *c))
        })
    }

    /// The start of the leftmost match wholly within `text[from..to]`.
    fn find(&self, text: &[char], from: usize, to: usize) -> Option<usize> {
        let m = self.len();
        if m == 0 {
            return (from <= to).then_some(from);
        }
        if to < from || to - from < m || to > text.len() {
            return None;
        }
        let words = self.any.len();
        let last = ((m - 1) / 64, 1u64 << ((m - 1) % 64));
        let mut state = vec![0u64; words];
        for (i, c) in text.iter().enumerate().take(to).skip(from) {
            let mask = self.masks.get(c).unwrap_or(&self.any);
            // state = ((state << 1) | 1) & mask, across the words.
            let mut carry = 1u64;
            for (s, k) in state.iter_mut().zip(mask) {
                let next = *s >> 63;
                *s = ((*s << 1) | carry) & k;
                carry = next;
            }
            if state[last.0] & last.1 != 0 {
                return Some(i + 1 - m);
            }
        }
        None
    }
}

/// A `:matches` pattern: its `*`-free segments. `*` any run, `?` one
/// character, `\` makes the next character literal (a trailing `\` is
/// itself).
#[derive(Debug, Clone)]
struct Glob {
    /// At least one; more than one when the pattern has a `*` (between each
    /// two).
    segments: Vec<Segment>,
}

impl Glob {
    fn new(value: &[char]) -> Self {
        let mut segments = Vec::new();
        let mut current: Vec<Option<char>> = Vec::new();
        let mut i = 0;
        while i < value.len() {
            match value[i] {
                '\\' if i + 1 < value.len() => {
                    current.push(Some(value[i + 1]));
                    i += 1;
                }
                '*' => segments.push(Segment::new(&std::mem::take(&mut current))),
                '?' => current.push(None),
                c => current.push(Some(c)),
            }
            i += 1;
        }
        segments.push(Segment::new(&current));
        Self { segments }
    }

    /// Whether the whole of `text` matches: the first segment at the start,
    /// the last at the end, the ones between leftmost in order (greedy
    /// leftmost is exact for `*`). Linear in the text per segment.
    fn matches(&self, text: &[char]) -> bool {
        let n = text.len();
        let (first, rest) = self.segments.split_first().expect("one segment at least");
        let Some((last, middle)) = rest.split_last() else {
            return first.len() == n && first.matches_at(text, 0);
        };
        if first.len() + last.len() > n
            || !first.matches_at(text, 0)
            || !last.matches_at(text, n - last.len())
        {
            return false;
        }
        let end = n - last.len();
        let mut at = first.len();
        for segment in middle {
            match segment.find(text, at, end) {
                Some(start) => at = start + segment.len(),
                None => return false,
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(from: &str, to: &[&str], cc: &[&str], subject: Option<&str>) -> Candidate {
        Candidate {
            id: MessageId(1),
            seen: false,
            flagged: false,
            deleted: false,
            subject: subject.map(str::to_owned),
            from: vec![from.to_owned()],
            to_cc: to.iter().chain(cc).map(|a| (*a).to_owned()).collect(),
            size: 20 * 1024,
            has_attachments: false,
        }
    }

    fn matches(rule: &Rule, m: &Candidate) -> bool {
        Matcher::new(rule).matches(m)
    }

    fn rule(match_kind: MatchKind, conditions: Vec<Condition>, actions: Vec<Action>) -> Rule {
        Rule {
            id: "r1".into(),
            name: "R".into(),
            enabled: true,
            match_kind,
            conditions,
            actions,
            stop: false,
        }
    }

    fn from(op: TextOp, value: &str) -> Condition {
        Condition::From {
            op,
            value: value.into(),
        }
    }

    #[test]
    fn text_tests_follow_sieve() {
        let m = message("Billing@Example.com", &[], &[], Some("Invoice #4471"));
        let read = vec![Action::MarkRead];
        let check = |c: Condition| matches(&rule(MatchKind::All, vec![c], read.clone()), &m);
        assert!(check(from(TextOp::Is, "billing@example.com")));
        assert!(!check(from(TextOp::Is, "billing@example")));
        assert!(check(from(TextOp::Contains, "ING@EX")));
        assert!(check(from(TextOp::Contains, "")));
        assert!(!check(from(TextOp::Contains, "ING@EXX")));
        assert!(check(from(TextOp::BeginsWith, "billing@")));
        assert!(check(from(TextOp::EndsWith, "@example.COM")));
        assert!(!check(from(TextOp::EndsWith, "@example.org")));
        assert!(check(from(TextOp::MatchesPattern, "*@*.com")));
        assert!(check(from(TextOp::MatchesPattern, "b?lling@*")));
        assert!(!check(from(TextOp::MatchesPattern, "b?ling@*")));
        assert!(check(from(TextOp::MatchesPattern, "*")));
        assert!(check(from(TextOp::MatchesPattern, "*billing@example.com*")));
        assert!(check(from(TextOp::MatchesPattern, "**i*i*g*@*e*")));
        assert!(!check(from(TextOp::MatchesPattern, "*@*.org")));
        assert!(!check(from(TextOp::MatchesPattern, "billing")));
        // A literal star: `\*` matches only "*".
        assert!(!check(from(TextOp::MatchesPattern, "billing\\*")));
        let subject = |op, v: &str| Condition::Subject {
            op,
            value: v.into(),
        };
        assert!(check(subject(TextOp::Contains, "invoice")));
        assert!(check(subject(TextOp::Contains, "e #44")));
        assert!(check(subject(TextOp::MatchesPattern, "Invoice #????")));
        assert!(!check(subject(TextOp::MatchesPattern, "Invoice #???")));
        assert!(check(subject(TextOp::MatchesPattern, "*#?4?1")));
        // No subject: no subject test matches.
        let bare = message("a@example.com", &[], &[], None);
        assert!(!matches(
            &rule(
                MatchKind::All,
                vec![subject(TextOp::Contains, "")],
                read.clone()
            ),
            &bare
        ));
        // Non-ASCII letters are compared as they are (i;ascii-casemap).
        let umlaut = message("a@example.com", &[], &[], Some("Über"));
        assert!(!matches(
            &rule(
                MatchKind::All,
                vec![subject(TextOp::Is, "über")],
                read.clone()
            ),
            &umlaut
        ));
        // A literal star and question mark in the text.
        let starry = message("a@example.com", &[], &[], Some("50% off *now*?"));
        assert!(matches(
            &rule(
                MatchKind::All,
                vec![subject(TextOp::MatchesPattern, "*\\*now\\*\\?")],
                read.clone()
            ),
            &starry
        ));
    }

    /// The pattern search against a plain backtracking matcher, on many
    /// short patterns and texts over a small alphabet.
    #[test]
    fn patterns_agree_with_a_plain_matcher() {
        fn plain(p: &[char], t: &[char]) -> bool {
            match p.split_first() {
                None => t.is_empty(),
                Some(('*', rest)) => (0..=t.len()).any(|i| plain(rest, &t[i..])),
                Some(('?', rest)) => !t.is_empty() && plain(rest, &t[1..]),
                Some((c, rest)) => t.first() == Some(c) && plain(rest, &t[1..]),
            }
        }
        let alphabet = ['a', 'b', '*', '?'];
        let mut seed = 0x2545_f491_u64;
        let mut next = |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            usize::try_from(seed % u64::try_from(n).unwrap()).unwrap()
        };
        for _ in 0..4000 {
            let p: Vec<char> = (0..next(7)).map(|_| alphabet[next(4)]).collect();
            let t: Vec<char> = (0..next(9)).map(|_| alphabet[next(2)]).collect();
            assert_eq!(
                Glob::new(&p).matches(&t),
                plain(&p, &t),
                "{} on {}",
                p.iter().collect::<String>(),
                t.iter().collect::<String>()
            );
        }
        // Segments longer than one word.
        let long: Vec<char> = "ab".repeat(100).chars().collect();
        let mut pattern = vec!['*'];
        pattern.extend("ab".repeat(70).chars());
        pattern.push('*');
        assert!(Glob::new(&pattern).matches(&long));
        pattern.insert(1, 'b');
        pattern.insert(1, 'b');
        assert!(!Glob::new(&pattern).matches(&long));
    }

    #[test]
    fn to_or_cc_size_attachment_and_any_all() {
        let mut m = message(
            "a@example.com",
            &["team@example.org"],
            &["family@example.com"],
            Some("Hi"),
        );
        let tocc = |v: &str| Condition::ToOrCc {
            op: TextOp::Is,
            value: v.into(),
        };
        let size = |op, amount, unit| Condition::Size { op, amount, unit };
        let r = |k, c| rule(k, c, vec![Action::Flag]);
        assert!(matches(
            &r(MatchKind::All, vec![tocc("family@example.com")]),
            &m
        ));
        assert!(matches(
            &r(MatchKind::All, vec![tocc("TEAM@example.org")]),
            &m
        ));
        assert!(!matches(
            &r(MatchKind::All, vec![tocc("x@example.org")]),
            &m
        ));
        // 20 KiB: over 19K, not over 20K (strict), under 21K.
        assert!(matches(
            &r(
                MatchKind::All,
                vec![size(SizeOp::LargerThan, 19, SizeUnit::Kb)]
            ),
            &m
        ));
        assert!(!matches(
            &r(
                MatchKind::All,
                vec![size(SizeOp::LargerThan, 20, SizeUnit::Kb)]
            ),
            &m
        ));
        assert!(matches(
            &r(
                MatchKind::All,
                vec![size(SizeOp::SmallerThan, 21, SizeUnit::Kb)]
            ),
            &m
        ));
        assert!(!matches(
            &r(
                MatchKind::All,
                vec![size(SizeOp::LargerThan, 1, SizeUnit::Mb)]
            ),
            &m
        ));
        assert!(!matches(
            &r(MatchKind::All, vec![Condition::HasAttachment]),
            &m
        ));
        m.has_attachments = true;
        assert!(matches(
            &r(MatchKind::All, vec![Condition::HasAttachment]),
            &m
        ));
        // All and Any.
        let miss = tocc("nobody@example.org");
        assert!(!matches(
            &r(MatchKind::All, vec![Condition::HasAttachment, miss.clone()]),
            &m
        ));
        assert!(matches(
            &r(MatchKind::Any, vec![Condition::HasAttachment, miss]),
            &m
        ));
    }

    #[test]
    fn plans_never_forward_copy_or_delete() {
        let r = rule(
            MatchKind::All,
            vec![from(TextOp::Contains, "x")],
            vec![
                Action::ForwardTo {
                    address: "a@example.net".into(),
                },
                Action::CopyTo {
                    folder: "Copies".into(),
                },
                Action::MarkRead,
                Action::MoveToTrash {
                    folder: "Trash".into(),
                },
            ],
        );
        let p = plan(&r);
        assert_eq!(p.flags.seen, Some(true));
        assert_eq!(p.flags.flagged, None);
        assert_eq!(p.target, Some(MoveWhere::Trash));
        assert_eq!(
            p.not_applied,
            vec![NotApplied::ForwardTo, NotApplied::CopyTo]
        );
        let only_forward = rule(
            MatchKind::All,
            vec![from(TextOp::Contains, "x")],
            vec![Action::ForwardTo {
                address: "a@example.net".into(),
            }],
        );
        assert!(plan(&only_forward).is_empty());
        let header = rule(
            MatchKind::All,
            vec![Condition::Header {
                header: "List-Id".into(),
                op: TextOp::Contains,
                value: "x".into(),
            }],
            vec![Action::Flag],
        );
        assert_eq!(unchecked_header(&header), Some("List-Id"));
    }

    /// Texts are compared by their first [`MAX_COMPARE_CHARS`] characters.
    #[test]
    fn long_texts_are_cut() {
        let long = format!("{}needle", "a".repeat(MAX_COMPARE_CHARS));
        let m = message("a@example.com", &[], &[], Some(&long));
        let subject = |op, v: &str| Condition::Subject {
            op,
            value: v.into(),
        };
        let check = |c| matches(&rule(MatchKind::All, vec![c], vec![Action::Flag]), &m);
        assert!(!check(subject(TextOp::Contains, "needle")));
        assert!(!check(subject(TextOp::EndsWith, "needle")));
        assert!(check(subject(TextOp::BeginsWith, "aaaa")));
        assert!(check(subject(TextOp::Contains, "aaaa")));
    }

    /// Hostile patterns over the longest texts compared stay fast: no
    /// backtracking.
    #[test]
    fn patterns_do_not_blow_up() {
        let hay: Vec<char> = "a".repeat(MAX_COMPARE_CHARS).chars().collect();
        let started = Instant::now();
        // `*a*a*…*b`: exponential for a naive matcher, quadratic for the
        // classic one-star backtracking.
        let hostile: Vec<char> = format!("{}b", "*a".repeat(400)).chars().collect();
        assert!(!Glob::new(&hostile).matches(&hay));
        let hostile: Vec<char> = format!("*{}b*", "a".repeat(990)).chars().collect();
        assert!(!Glob::new(&hostile).matches(&hay));
        let hostile: Vec<char> = format!("*{}b*", "?".repeat(990)).chars().collect();
        assert!(!Glob::new(&hostile).matches(&hay));
        let contains = Segment::new(
            &"a".repeat(999)
                .chars()
                .map(Some)
                .chain([Some('b')])
                .collect::<Vec<_>>(),
        );
        assert_eq!(contains.find(&hay, 0, hay.len()), None);
        let pieces = Glob::new(&"*a".repeat(200).chars().collect::<Vec<_>>());
        assert!(pieces.matches(&hay));
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "{:?}",
            started.elapsed()
        );
    }

    /// The scan stops at its deadline.
    #[test]
    fn the_scan_stops_at_its_deadline() {
        let r = rule(
            MatchKind::All,
            vec![from(TextOp::Contains, "a")],
            vec![Action::Flag],
        );
        let matcher = Matcher::new(&r);
        let all: Vec<Candidate> = (0..10)
            .map(|_| message("a@example.com", &[], &[], None))
            .collect();
        assert_eq!(
            scan(&matcher, &all, Instant::now() + Duration::from_secs(60)),
            Scan::Done((0..10).collect())
        );
        assert_eq!(scan(&matcher, &all, Instant::now()), Scan::TimedOut(0));
        let mut deleted = all[0].clone();
        deleted.deleted = true;
        assert_eq!(
            scan(
                &matcher,
                &[deleted],
                Instant::now() + Duration::from_secs(60)
            ),
            Scan::Done(Vec::new())
        );
    }
}
