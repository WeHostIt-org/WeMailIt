//! Mail filters as Sieve scripts (RFC 5228): the rule model of the Filters page
//! (`design/mockups/filters.html`), a writer and a reader for WeMailIt's own
//! scripts.
//!
//! - [`model`]: [`Rule`], its [`Condition`]s and [`Action`]s.
//! - [`writer`]: [`validate_rules`], [`write_script`] and [`write_section`].
//! - [`reader`]: [`read_script`], which recognises only what the writer wrote.
//! - [`vacation`]: the vacation reply (out-of-office), written first in
//!   WeMailIt's section; a script with one is format 2 (see that module).
//!
//! The scripts are stored on the mail server over ManageSieve
//! ([`crate::managesieve`]).
//!
//! # The script format (version 1)
//!
//! ```text
//! # WeMailIt filters, format 1. Edit these rules in WeMailIt.
//! require ["fileinto", "imap4flags"]; # wemailit:require
//!
//! # --- BEGIN WeMailIt rules ---
//! # wemailit:rule {"id":"r1","name":"Invoices","enabled":true,…}
//! if address :all :contains "from" "billing@example.com" {
//!   addflag "\\Seen";
//!   fileinto "Invoices";
//! }
//! # --- END WeMailIt rules ---
//! ```
//!
//! Lines end in CRLF. Each rule's comment line holds the whole rule as JSON;
//! the reader takes the rules from those lines and accepts the script only if
//! writing them again gives the same text. Rules made elsewhere are never
//! parsed or rewritten: see [`Elsewhere`] for the extension point where they
//! will be handled once that is designed.
//!
//! # Format stability
//!
//! Within one [`FORMAT_VERSION`] the writer's output for rules that were
//! valid before must never change, and validation may only get looser
//! (never refuse a rule it accepted). Otherwise scripts already on servers
//! would stop reading as WeMailIt's. Any other change needs a new format
//! version, and the reader must go on reading the old ones
//! (test `format_1_output_for_existing_rules_never_changes`).
//!
//! # Case
//!
//! Text conditions ignore case. With the default [`WriteOptions`] that is
//! Sieve's `i;ascii-casemap`: ASCII letters only (`Ü` does not match `ü`).
//! With [`WriteOptions::for_server`] on a server that offers
//! `comparator-i;unicode-casemap` (RFC 5051), every text test carries
//! `:comparator "i;unicode-casemap"` and the script requires it.

pub mod model;
pub mod reader;
pub mod vacation;
pub mod writer;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod vacation_tests;

pub use model::{
    required_extensions, Action, Condition, MatchKind, Rule, SizeOp, SizeUnit, TextOp,
};
pub use reader::{
    read_ours, read_script, rule_code, vacation_code, Elsewhere, OurScript, ScriptReading,
};
pub use vacation::{
    precheck as precheck_vacation, prepare as prepare_vacation,
    prepare_keeping as prepare_vacation_keeping, read_foreign as read_foreign_vacation,
    validate_vacation, Foreign as ForeignReading, ForeignVacation, Vacation, VacationDates,
    VacationField, VacationInput, VacationIssue, VacationProblem,
};
pub use writer::{
    forward_limit_warning, forward_problems, validate_rules, write_script, write_script_full,
    write_script_with, write_section, write_section_full, write_section_with, ForwardLimitWarning,
    Problem, RuleField, RuleProblem, SieveSection, WriteError, WriteOptions, SCRIPT_FIELD,
    UNICODE_CASEMAP,
};

/// The script format this version writes and reads.
pub const FORMAT_VERSION: u32 = 1;
/// Start of the first line of every WeMailIt script; the format version follows.
pub const HEADER_PREFIX: &str = "# WeMailIt filters, format ";
/// First line of WeMailIt's block of rules.
pub const SECTION_BEGIN: &str = "# --- BEGIN WeMailIt rules ---";
/// Last line of WeMailIt's block of rules.
pub const SECTION_END: &str = "# --- END WeMailIt rules ---";
/// Start of each rule's comment line; the rule as JSON follows.
pub const RULE_PREFIX: &str = "# wemailit:rule ";

/// Most rules in one script.
pub const MAX_RULES: usize = 500;
/// Largest script the writer produces and the reader looks at (Dovecot's
/// default limit is 1 MiB).
pub const MAX_SCRIPT_BYTES: usize = 512 * 1024;
/// Longest rule name, in characters.
pub const MAX_NAME_CHARS: usize = 200;
/// Longest text to look for, in bytes.
pub const MAX_VALUE_BYTES: usize = 1000;
/// Longest header name, in bytes.
pub const MAX_HEADER_NAME_BYTES: usize = 100;
/// Longest folder name, in bytes.
pub const MAX_FOLDER_BYTES: usize = 1000;
/// Longest forwarding address, in bytes.
pub const MAX_ADDRESS_BYTES: usize = 254;
/// Most conditions in one rule.
pub const MAX_CONDITIONS: usize = 50;
/// Most actions in one rule.
pub const MAX_ACTIONS: usize = 50;
/// Most enabled forwarding rules in one script (fewer when the server's
/// `MAXREDIRECTS` is smaller: see [`forward_problems`]).
pub const MAX_FORWARDS: usize = 20;
