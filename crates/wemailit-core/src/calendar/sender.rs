//! Whether the sender of a mail is verified (Calendar round three): read
//! from the `Authentication-Results` header (RFC 8601) the person's own
//! mail server added on delivery.
//!
//! What is trusted, exactly:
//!
//! - **Only the topmost `Authentication-Results` header**, and only when its
//!   `authserv-id` is the account's own mail server (its IMAP or SMTP host
//!   name). Headers further down are ignored: the sender could have
//!   written them. A topmost header naming another server is not trusted.
//! - **A pass, aligned with the `From` domain**: `dmarc=pass` (with a
//!   `header.from` that is the `From` domain, when it is given), or
//!   `dkim=pass` whose signing domain (`header.d`, else the domain of
//!   `header.i`) is the `From` domain or a parent or child of it.
//! - **Anything else is unverified**: no header, a header from another
//!   server, a failure, a pass for another domain, mail from the person's
//!   own domain the server did not check.
//!
//! The assumption this rests on: the person's server (Mailcow's rspamd)
//! adds its own header on top of every incoming mail. A server that adds
//! none would let a forged header written by the sender be the topmost one;
//! `docs/development.md` ("Needs A Real SOGo Test") lists checking this.

/// Most bytes of a mail's header block read.
const MAX_HEADER_BYTES: usize = 256 * 1024;

/// The header block of `raw` (up to the first empty line), unfolded, as
/// `(name, value)` in order.
fn headers(raw: &[u8]) -> Vec<(String, String)> {
    let head = &raw[..raw.len().min(MAX_HEADER_BYTES)];
    let text = String::from_utf8_lossy(head);
    let mut out: Vec<(String, String)> = Vec::new();
    for line in text.split('\n') {
        let line = line.strip_suffix('\r').unwrap_or(line);
        if line.is_empty() {
            break;
        }
        if line.starts_with([' ', '\t']) {
            if let Some((_, v)) = out.last_mut() {
                v.push(' ');
                v.push_str(line.trim());
            }
            continue;
        }
        if let Some((n, v)) = line.split_once(':') {
            out.push((n.trim().to_owned(), v.trim().to_owned()));
        }
    }
    out
}

/// `value` without its comments (`(...)`, nested), quotes kept as text.
fn without_comments(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut depth = 0usize;
    let mut quoted = false;
    let mut escaped = false;
    for c in value.chars() {
        if escaped {
            escaped = false;
            if depth == 0 {
                out.push(c);
            }
            continue;
        }
        match c {
            '\\' => escaped = true,
            '"' if depth == 0 => {
                quoted = !quoted;
                out.push(c);
            }
            '(' if !quoted => depth += 1,
            ')' if !quoted && depth > 0 => depth -= 1,
            _ if depth == 0 => out.push(c),
            _ => {}
        }
    }
    out
}

/// Whether signing domain `d` is aligned with `from` (relaxed: the same, or
/// one a sub-domain of the other; the shorter has a dot).
fn aligned(d: &str, from: &str) -> bool {
    let d = d.trim().trim_end_matches('.').to_ascii_lowercase();
    let from = from.trim().trim_end_matches('.').to_ascii_lowercase();
    if d.is_empty() || from.is_empty() {
        return false;
    }
    if d == from {
        return true;
    }
    let (short, long) = if d.len() < from.len() {
        (&d, &from)
    } else {
        (&from, &d)
    };
    short.contains('.') && long.ends_with(&format!(".{short}"))
}

/// Whether the mail `raw` (whole, or its header block) from an address in
/// domain `from_domain` was verified by its own mail server, one of `hosts`
/// (see the module for exactly what is trusted).
pub(crate) fn sender_verified(raw: &[u8], from_domain: &str, hosts: &[String]) -> bool {
    let Some((_, value)) = headers(raw)
        .into_iter()
        .find(|(n, _)| n.eq_ignore_ascii_case("Authentication-Results"))
    else {
        return false;
    };
    let value = without_comments(&value);
    let mut parts = value.split(';');
    let id = parts
        .next()
        .and_then(|p| p.split_whitespace().next())
        .unwrap_or_default()
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if id.is_empty()
        || !hosts
            .iter()
            .any(|h| h.trim().trim_end_matches('.').eq_ignore_ascii_case(&id))
    {
        return false;
    }
    for part in parts {
        let mut tokens = part.split_whitespace();
        let Some((method, result)) = tokens.next().and_then(|t| t.split_once('=')) else {
            continue;
        };
        let method = method
            .split('/')
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        if !result.eq_ignore_ascii_case("pass") {
            continue;
        }
        let props: Vec<(String, String)> = tokens
            .filter_map(|t| t.split_once('='))
            .map(|(k, v)| (k.to_ascii_lowercase(), v.trim_matches('"').to_owned()))
            .collect();
        let prop = |name: &str| props.iter().find(|(k, _)| k == name).map(|(_, v)| v);
        match method.as_str() {
            "dmarc" => {
                if prop("header.from").is_none_or(|f| {
                    f.trim_end_matches('.')
                        .eq_ignore_ascii_case(from_domain.trim_end_matches('.'))
                }) {
                    return true;
                }
            }
            "dkim" => {
                let d = prop("header.d").cloned().or_else(|| {
                    prop("header.i").map(|i| i.rsplit('@').next().unwrap_or_default().to_owned())
                });
                if d.is_some_and(|d| aligned(&d, from_domain)) {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mail(head: &str) -> Vec<u8> {
        format!("{head}From: Bo <bo@partner.example>\r\nSubject: x\r\n\r\nbody\r\n").into_bytes()
    }

    fn hosts() -> Vec<String> {
        vec!["mail.example.org".to_owned()]
    }

    #[test]
    fn only_the_top_header_of_the_own_server_counts() {
        let pass = "Authentication-Results: mail.example.org; dkim=pass header.d=partner.example \
                    header.s=s1; dmarc=pass (policy=reject) header.from=partner.example\r\n";
        assert!(sender_verified(&mail(pass), "partner.example", &hosts()));
        // Folded, with comments, and an aligned sub-domain signature.
        let folded = "Authentication-Results: mail.example.org (rspamd);\r\n\tdkim=pass \
                      (good) header.d=mx.partner.example;\r\n spf=fail\r\n";
        assert!(sender_verified(&mail(folded), "partner.example", &hosts()));
        // A header the sender wrote, below the server's own: ignored.
        let forged = "Authentication-Results: mail.example.org; dmarc=fail \
                      header.from=partner.example\r\nAuthentication-Results: mail.example.org; \
                      dmarc=pass header.from=partner.example\r\n";
        assert!(!sender_verified(&mail(forged), "partner.example", &hosts()));
        // Another server's header on top: not trusted.
        let other = "Authentication-Results: evil.example; dmarc=pass\r\n";
        assert!(!sender_verified(&mail(other), "partner.example", &hosts()));
        // No header at all (also mail from the person's own domain).
        assert!(!sender_verified(&mail(""), "example.org", &hosts()));
        // A pass for another domain, and an unaligned signature.
        let elsewhere = "Authentication-Results: mail.example.org; dmarc=pass \
                         header.from=evil.example; dkim=pass header.d=evil.example\r\n";
        assert!(!sender_verified(
            &mail(elsewhere),
            "partner.example",
            &hosts()
        ));
        // `example` alone is no signing domain for `partner.example`.
        let tld = "Authentication-Results: mail.example.org; dkim=pass header.d=example\r\n";
        assert!(!sender_verified(&mail(tld), "partner.example", &hosts()));
        // The header block ends at the first empty line.
        let body = b"From: bo@partner.example\r\n\r\nAuthentication-Results: mail.example.org; \
                     dmarc=pass\r\n";
        assert!(!sender_verified(body, "partner.example", &hosts()));
    }

    #[test]
    fn alignment_is_relaxed_but_not_loose() {
        assert!(aligned("partner.example", "partner.example"));
        assert!(aligned("PARTNER.example.", "mail.partner.example"));
        assert!(!aligned("rtner.example", "partner.example"));
        assert!(!aligned("", "partner.example"));
        assert_eq!(without_comments("a (b (c)) d \"(e)\""), "a  d \"(e)\"");
    }
}
