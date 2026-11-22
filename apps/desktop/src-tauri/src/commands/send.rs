//! Checking a send before the engine sees it: the server's rules
//! (`crates/wemailit-server/src/api/send.rs` `prepare`), field for field, so the
//! composer gets the same `422`/`413` answers on the desktop as in the browser.
//! The engine checks the draft again.

use std::collections::HashSet;

use base64::Engine as _;
use wemailit_core::{
    Account, Draft, EmailAddress, EngineLimits, ErrorCode as MailCode, IdempotencyKey, MailError,
    OutgoingAttachment,
};

use super::error::{mail_error, CommandError, ErrorCode, FieldError};
use super::wire::SendMessageRequest;

/// Longest subject, in characters.
const MAX_SUBJECT_CHARS: usize = 998;
/// Longest display name, in characters.
const MAX_NAME_CHARS: usize = 256;
/// Longest attachment file name, in characters.
const MAX_FILENAME_CHARS: usize = 255;

fn no_controls(value: &str, allow_tab: bool) -> bool {
    !value
        .chars()
        .any(|c| c.is_control() && !(allow_tab && c == '\t'))
}

/// The engine's address rules: `local@domain`, dot-atoms, at most 254 bytes.
pub fn address_ok(address: &str) -> bool {
    const SPECIALS: &[char] = &['<', '>', '(', ')', '[', ']', '\\', ',', ';', ':', '"', '@'];
    if !no_controls(address, false) || address.len() > 254 {
        return false;
    }
    let Some((local, domain)) = address.rsplit_once('@') else {
        return false;
    };
    let dot_atom_ok = |s: &str| {
        !s.is_empty()
            && !s.starts_with('.')
            && !s.ends_with('.')
            && !s.contains("..")
            && !s
                .chars()
                .any(|c| c.is_whitespace() || SPECIALS.contains(&c))
    };
    dot_atom_ok(local)
        && dot_atom_ok(domain)
        && domain
            .chars()
            .all(|c| c.is_alphanumeric() || c == '-' || c == '.')
}

/// A bare `type/subtype` of token characters.
pub fn content_type_ok(value: &str) -> bool {
    let token_ok = |s: &str| {
        !s.is_empty()
            && s.len() <= 127
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || "!#$&-^_.+".contains(c))
    };
    matches!(value.split_once('/'), Some((t, s)) if token_ok(t) && token_ok(s))
}

#[derive(Default)]
struct Errors(Vec<FieldError>);

impl Errors {
    fn add(&mut self, field: impl Into<String>, code: &str, message: impl Into<String>) {
        self.0.push(FieldError {
            field: field.into(),
            code: code.to_owned(),
            message: message.into(),
        });
    }
}

fn check_name(errors: &mut Errors, field: &str, name: Option<&str>) {
    if let Some(name) = name {
        if !no_controls(name, true) || name.chars().count() > MAX_NAME_CHARS {
            errors.add(
                field,
                "invalid",
                "Use at most 256 characters without line breaks.",
            );
        }
    }
}

fn clean_name(name: Option<String>) -> Option<String> {
    name.map(|n| n.trim().to_owned()).filter(|n| !n.is_empty())
}

/// A checked draft, ready for the engine.
pub struct Prepared {
    /// The idempotency key.
    pub key: IdempotencyKey,
    /// The draft (without its link; the caller resolves that).
    pub draft: Draft,
    /// Each recipient's place in the request (`to[0]` …) and address.
    pub recipients: Vec<(String, String)>,
}

fn attachment_too_large(i: usize, limits: &EngineLimits) -> FieldError {
    FieldError {
        field: format!("attachments[{i}]"),
        code: "too_large".to_owned(),
        message: format!(
            "Each file can be at most {} bytes.",
            limits.max_attachment_size
        ),
    }
}

/// Checks `req` for sending from `account`: `422` with every problem found, or
/// `413` when the decoded draft is over the limits.
///
/// # Errors
///
/// The answer to give instead.
#[allow(clippy::too_many_lines)] // one check per field, in request order
pub fn prepare(
    req: SendMessageRequest,
    account: &Account,
    limits: &EngineLimits,
) -> Result<Prepared, CommandError> {
    let mut errors = Errors::default();
    let key = IdempotencyKey::new(req.idempotency_key);
    if key.is_err() {
        errors.add(
            "idempotencyKey",
            "invalid",
            "Use 1 to 128 letters, digits, '.', '_', ':' or '-'.",
        );
    }
    let mut from_name = None;
    if let Some(from) = req.from {
        check_name(&mut errors, "from.name", from.name.as_deref());
        if !from.address.eq_ignore_ascii_case(&account.config.email) {
            errors.add(
                "from.address",
                "not_allowed",
                "You can only send from this account's own address.",
            );
        }
        from_name = clean_name(from.name);
    }
    let mut recipients = Vec::new();
    let mut lists: [Vec<EmailAddress>; 3] = Default::default();
    for (list, (field, input)) in
        lists
            .iter_mut()
            .zip([("to", req.to), ("cc", req.cc), ("bcc", req.bcc)])
    {
        for (i, a) in input.into_iter().enumerate() {
            check_name(
                &mut errors,
                &format!("{field}[{i}].name"),
                a.name.as_deref(),
            );
            let address = a.address.trim().to_owned();
            if !address_ok(&address) {
                errors.add(
                    format!("{field}[{i}].address"),
                    "invalid",
                    "This is not a complete email address.",
                );
            }
            recipients.push((format!("{field}[{i}]"), address.clone()));
            list.push(EmailAddress {
                name: clean_name(a.name),
                address,
            });
        }
    }
    if recipients.is_empty() {
        errors.add(
            "to",
            "required",
            "Add at least one recipient in To, Cc or Bcc.",
        );
    } else if recipients.len() > limits.max_recipients {
        errors.add(
            "recipients",
            "too_many",
            format!(
                "A message can go to at most {} recipients.",
                limits.max_recipients
            ),
        );
    }
    if !no_controls(&req.subject, true) {
        errors.add(
            "subject",
            "invalid",
            "The subject must not contain line breaks.",
        );
    } else if req.subject.chars().count() > MAX_SUBJECT_CHARS {
        errors.add("subject", "too_long", "Use at most 998 characters.");
    }
    if req.text.contains('\0') {
        errors.add(
            "text",
            "invalid",
            "The text must not contain NUL characters.",
        );
    }
    if req.html.as_deref().is_some_and(|h| h.contains('\0')) {
        errors.add(
            "html",
            "invalid",
            "The HTML must not contain NUL characters.",
        );
    }
    if req.attachments.len() > limits.max_attachments {
        errors.add(
            "attachments",
            "too_many",
            format!(
                "A message can carry at most {} attachments.",
                limits.max_attachments
            ),
        );
    }
    let mut too_large: Vec<FieldError> = Vec::new();
    let mut attachments = Vec::with_capacity(req.attachments.len().min(limits.max_attachments));
    for (i, a) in req.attachments.into_iter().enumerate() {
        let filename = a.filename.trim();
        if filename.is_empty()
            || filename.chars().count() > MAX_FILENAME_CHARS
            || !no_controls(filename, false)
        {
            errors.add(
                format!("attachments[{i}].filename"),
                "invalid",
                "Use a file name of 1 to 255 characters.",
            );
        }
        if !content_type_ok(&a.content_type) {
            errors.add(
                format!("attachments[{i}].contentType"),
                "invalid",
                "Use a MIME type such as application/pdf, without parameters.",
            );
        }
        // Refuse a file that is clearly too large before decoding it.
        if a.content_base64.len() / 4 * 3 > limits.max_attachment_size.saturating_add(3) {
            too_large.push(attachment_too_large(i, limits));
            continue;
        }
        match base64::engine::general_purpose::STANDARD.decode(a.content_base64.as_bytes()) {
            Ok(data) if data.len() > limits.max_attachment_size => {
                too_large.push(attachment_too_large(i, limits));
            }
            Ok(data) => attachments.push(OutgoingAttachment {
                filename: filename.to_owned(),
                content_type: a.content_type.to_ascii_lowercase(),
                data,
            }),
            Err(_) => errors.add(
                format!("attachments[{i}].contentBase64"),
                "invalid",
                "The file content is not valid base64.",
            ),
        }
    }
    let Ok(key) = key else {
        return Err(CommandError::validation(errors.0));
    };
    if !errors.0.is_empty() {
        return Err(CommandError::validation(errors.0));
    }
    let size = attachments
        .iter()
        .fold(req.subject.len() + req.text.len(), |n, a| {
            n.saturating_add(a.data.len())
        })
        .saturating_add(req.html.as_ref().map_or(0, String::len));
    if too_large.is_empty() && size > limits.max_draft_size {
        too_large.push(FieldError {
            field: "message".to_owned(),
            code: "too_large".to_owned(),
            message: format!(
                "A message can carry at most {} bytes in all.",
                limits.max_draft_size
            ),
        });
    }
    if !too_large.is_empty() {
        return Err(CommandError {
            fields: Some(too_large),
            ..CommandError::new(
                413,
                ErrorCode::MessageTooLarge,
                "The message is larger than WeMailIt sends.",
            )
        });
    }
    let [to, cc, bcc] = lists;
    let display = account.config.display_name.trim();
    let name = from_name.or_else(|| (!display.is_empty()).then(|| display.to_owned()));
    Ok(Prepared {
        key,
        draft: Draft {
            from: Some(EmailAddress {
                name,
                address: account.config.email.clone(),
            }),
            to,
            cc,
            bcc,
            reply_to: Vec::new(),
            subject: req.subject,
            text: req.text,
            html: req.html,
            attachments,
            link: None,
        },
        recipients,
    })
}

/// `422`: the message replied to or forwarded is not a message of this account.
pub fn link_not_found() -> CommandError {
    CommandError::problem(
        "link.messageId",
        "not_found",
        "The message you are replying to or forwarding was not found.",
    )
}

/// Maps a failed send (the server's `send_error`). Nothing was sent, except for
/// `send_outcome_unknown`.
pub fn send_error(
    err: &MailError,
    recipients: &[(String, String)],
    has_link: bool,
) -> CommandError {
    match err.code {
        MailCode::Busy => {
            CommandError::mail_busy("The mail connections are busy. Wait a moment and try again.")
        }
        MailCode::OutcomeUnknown => CommandError::new(
            502,
            ErrorCode::SendOutcomeUnknown,
            "The connection to the mail server broke after the message was handed over, so it \
             may have been sent. Check the Sent folder or ask a recipient before sending it \
             again.",
        ),
        MailCode::ServerRejected if !err.rejected.is_empty() => recipients_refused(err, recipients),
        MailCode::TooLarge => CommandError::new(
            413,
            ErrorCode::MessageTooLarge,
            "The mail server refused the message because it is too large.",
        ),
        // An SMTP 535, or no stored password: nothing was sent, and the stored
        // password is kept (as on the server).
        MailCode::AuthenticationFailed => CommandError::new(
            422,
            ErrorCode::SendSignInRejected,
            "The mail server did not accept the sign-in for sending. Nothing was sent.",
        ),
        MailCode::NotFound if has_link => link_not_found(),
        MailCode::InvalidInput => CommandError::problem(
            "message",
            "invalid",
            "The message could not be sent as it is.",
        ),
        _ => mail_error(err),
    }
}

/// `422 recipients_refused`, one field per refused recipient, with the
/// engine's sanitised short reason (as on the server).
fn recipients_refused(err: &MailError, recipients: &[(String, String)]) -> CommandError {
    let mut used = HashSet::new();
    let fields = err
        .rejected
        .iter()
        .map(|r| {
            let place = recipients
                .iter()
                .enumerate()
                .find(|(i, (_, a))| a.eq_ignore_ascii_case(&r.address) && !used.contains(i))
                .map(|(i, (f, _))| (i, f.clone()));
            let field = match place {
                Some((i, f)) => {
                    used.insert(i);
                    f
                }
                None => "recipients".to_owned(),
            };
            FieldError {
                field,
                code: r.code.to_string(),
                message: r.reason.clone(),
            }
        })
        .collect();
    CommandError {
        fields: Some(fields),
        ..CommandError::new(
            422,
            ErrorCode::RecipientsRefused,
            "The mail server refused every recipient. Nothing was sent.",
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_follow_the_engine_rules() {
        for ok in [
            "a@example.org",
            "first.last+tag@sub.example.co",
            "ü@exämple.de",
        ] {
            assert!(address_ok(ok), "{ok}");
        }
        for bad in [
            "",
            "a",
            "a@",
            "@b",
            "a b@c.d",
            "a@@b",
            "\"a\"@b",
            "a@[1.2.3.4]",
            "a..b@c",
            "a\r\nBcc: x@y@z",
        ] {
            assert!(!address_ok(bad), "{bad:?}");
        }
    }

    #[test]
    fn content_types_are_bare_mime_types() {
        assert!(content_type_ok("application/pdf"));
        for bad in ["", "pdf", "text/plain; charset=utf-8", "a/b\r\nX: y"] {
            assert!(!content_type_ok(bad), "{bad:?}");
        }
    }
}
