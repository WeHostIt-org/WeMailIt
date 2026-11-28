//! The rules a person can make in WeMailIt's Filters page
//! (`design/mockups/filters.html`), as data.
//!
//! The model holds exactly what the rule editor offers and nothing more: a rule
//! that cannot be written as one of these is a rule "made elsewhere" and is never
//! turned into one (see [`super::reader`]).

use serde::{Deserialize, Serialize};

/// One filter rule. Rules run in list order, top to bottom.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    /// Stable id, unique in the list: 1 to 64 ASCII letters, digits, `-` or `_`.
    pub id: String,
    /// The name shown in the list (`Invoices`). Any text without control
    /// characters, at most [`super::MAX_NAME_CHARS`] characters.
    pub name: String,
    /// Off rules stay in the script but never match (`allof (false, …)`).
    pub enabled: bool,
    /// Whether all conditions or any one of them must match.
    #[serde(rename = "match")]
    pub match_kind: MatchKind,
    /// At least one. ("Every Message", a rule without conditions, is not in
    /// the first round; mockup view 2, decision 7.)
    pub conditions: Vec<Condition>,
    /// At least one.
    pub actions: Vec<Action>,
    /// Stop Processing: no later rule (WeMailIt's or made elsewhere) runs for a
    /// message this rule matched.
    pub stop: bool,
}

/// How a rule's conditions combine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MatchKind {
    /// Every condition must match (`allof`).
    All,
    /// One condition is enough (`anyof`).
    Any,
}

/// What a condition checks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "field", rename_all = "snake_case", deny_unknown_fields)]
pub enum Condition {
    /// The sender's address (`address :all "from"`).
    From {
        /// How the text is compared.
        op: TextOp,
        /// What to look for.
        value: String,
    },
    /// Any address in To or Cc (`address :all ["to", "cc"]`).
    ToOrCc {
        /// How the text is compared.
        op: TextOp,
        /// What to look for.
        value: String,
    },
    /// The subject (`header "subject"`).
    Subject {
        /// How the text is compared.
        op: TextOp,
        /// What to look for.
        value: String,
    },
    /// Any other header, such as `List-Id`.
    Header {
        /// The header's name: printable ASCII without spaces or `:`.
        header: String,
        /// How the text is compared.
        op: TextOp,
        /// What to look for.
        value: String,
    },
    /// The message size (`size :over` / `size :under`).
    Size {
        /// Larger or smaller.
        op: SizeOp,
        /// A whole number from 1 to 999 999.
        amount: u32,
        /// KB or MB.
        unit: SizeUnit,
    },
    /// Has An Attachment: some part has a file name. Needs the server's Sieve
    /// `mime` extension (RFC 5703); the page offers it only then.
    HasAttachment,
}

/// How a text condition compares. Comparisons ignore ASCII case (Sieve's
/// default `i;ascii-casemap` comparator).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextOp {
    /// `:contains`.
    Contains,
    /// `:is`.
    Is,
    /// `:matches "text*"`, with `*`, `?` and `\` in the text taken literally.
    BeginsWith,
    /// `:matches "*text"`, with `*`, `?` and `\` in the text taken literally.
    EndsWith,
    /// `:matches` with the text as the pattern: `*` is any run of characters,
    /// `?` one character, `\` makes the next one literal.
    MatchesPattern,
}

/// Size comparison.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SizeOp {
    /// Is Larger Than (`:over`).
    LargerThan,
    /// Is Smaller Than (`:under`).
    SmallerThan,
}

/// Size unit (Sieve's `K` and `M` quantifiers: 1024 and 1024² bytes).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SizeUnit {
    /// Kilobytes (`K`).
    Kb,
    /// Megabytes (`M`).
    Mb,
}

/// What a rule does with a matching message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    /// Move To Folder (`fileinto`). At most one per rule, and not together with
    /// [`Action::MoveToTrash`].
    MoveTo {
        /// The folder's full name, decoded (UTF-8, as [`crate::Folder::name`]),
        /// with the server's hierarchy delimiter. Never IMAP's modified UTF-7.
        folder: String,
    },
    /// Copy To Folder (`fileinto :copy`).
    CopyTo {
        /// As for [`Action::MoveTo`].
        folder: String,
    },
    /// Mark Read (`addflag "\\Seen"`).
    MarkRead,
    /// Flag (`addflag "\\Flagged"`).
    Flag,
    /// Delete: move to the account's Trash folder (`fileinto`), never Sieve's
    /// `discard`.
    MoveToTrash {
        /// The account's Trash folder name, as for [`Action::MoveTo`].
        folder: String,
    },
    /// Forward To one address, always keeping a copy here (`redirect :copy`).
    /// At most one per rule.
    ForwardTo {
        /// One full address, `name@example.net`.
        address: String,
    },
}

impl Rule {
    /// The address this rule forwards to, if it forwards (for the forwarding
    /// panel and the amber edge).
    pub fn forwards_to(&self) -> Option<&str> {
        self.actions.iter().find_map(|a| match a {
            Action::ForwardTo { address } => Some(address.as_str()),
            _ => None,
        })
    }

    /// Every folder the rule files into, in action order (for the Folder
    /// Missing check against the account's folder list).
    pub fn folders(&self) -> impl Iterator<Item = &str> {
        self.actions.iter().filter_map(|a| match a {
            Action::MoveTo { folder }
            | Action::CopyTo { folder }
            | Action::MoveToTrash { folder } => Some(folder.as_str()),
            _ => None,
        })
    }
}

/// The Sieve extensions `rules` need, in the order the script's `require`
/// names them. Compare with the server's list
/// ([`crate::managesieve::Capabilities::sieve_extensions`]) before saving.
pub fn required_extensions(rules: &[Rule]) -> Vec<&'static str> {
    let (mut fileinto, mut copy, mut flags, mut mime) = (false, false, false, false);
    for rule in rules {
        for action in &rule.actions {
            match action {
                Action::MoveTo { .. } | Action::MoveToTrash { .. } => fileinto = true,
                Action::CopyTo { .. } => {
                    fileinto = true;
                    copy = true;
                }
                Action::ForwardTo { .. } => copy = true,
                Action::MarkRead | Action::Flag => flags = true,
            }
        }
        if rule
            .conditions
            .iter()
            .any(|c| matches!(c, Condition::HasAttachment))
        {
            mime = true;
        }
    }
    [
        (fileinto, "fileinto"),
        (copy, "copy"),
        (flags, "imap4flags"),
        (mime, "mime"),
    ]
    .into_iter()
    .filter_map(|(needed, name)| needed.then_some(name))
    .collect()
}
