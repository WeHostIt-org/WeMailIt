//! IMAP modified UTF-7 mailbox names (RFC 3501 section 5.1.3).

use base64::alphabet::IMAP_MUTF7;
use base64::engine::general_purpose::{GeneralPurpose, NO_PAD};
use base64::Engine as _;

const MUTF7: GeneralPurpose = GeneralPurpose::new(&IMAP_MUTF7, NO_PAD);

/// Decodes a modified UTF-7 mailbox name. Returns the input unchanged if it is not
/// valid modified UTF-7 (some servers send raw UTF-8).
pub(crate) fn decode(name: &str) -> String {
    try_decode(name).unwrap_or_else(|| name.to_owned())
}

/// Encodes a run of characters outside printable US-ASCII as one modified
/// UTF-7 shift sequence: `&`, the UTF-16 code units in modified base64, `-`.
/// An empty run gives an empty string.
pub(crate) fn encode_run(run: &str) -> String {
    if run.is_empty() {
        return String::new();
    }
    let bytes: Vec<u8> = run.encode_utf16().flat_map(u16::to_be_bytes).collect();
    format!("&{}-", MUTF7.encode(bytes))
}

fn try_decode(name: &str) -> Option<String> {
    let mut out = String::with_capacity(name.len());
    let mut rest = name;
    while let Some(start) = rest.find('&') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let end = after.find('-')?;
        let encoded = &after[..end];
        if encoded.is_empty() {
            out.push('&');
        } else {
            let bytes = MUTF7.decode(encoded).ok()?;
            if bytes.len() % 2 != 0 {
                return None;
            }
            let units: Vec<u16> = bytes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| u16::from_be_bytes([c[0], c[1]]))
                .collect();
            out.push_str(&String::from_utf16(&units).ok()?);
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::{decode, encode_run};

    #[test]
    fn decodes_rfc3501_examples() {
        assert_eq!(decode("INBOX"), "INBOX");
        assert_eq!(decode("Entw&APw-rfe"), "Entwürfe");
        assert_eq!(decode("Gel&APY-schte Elemente"), "Gelöschte Elemente");
        assert_eq!(decode("&U,BTFw-"), "台北");
        assert_eq!(decode("Tom &- Jerry"), "Tom & Jerry");
        assert_eq!(
            decode("~peter/mail/&U,BTFw-/&ZeVnLIqe-"),
            "~peter/mail/台北/日本語"
        );
        // Invalid input is returned as is.
        assert_eq!(decode("broken&AAA"), "broken&AAA");
    }

    #[test]
    fn encodes_runs_as_rfc3501_does() {
        assert_eq!(encode_run(""), "");
        assert_eq!(encode_run("ü"), "&APw-");
        assert_eq!(encode_run("台北"), "&U,BTFw-");
        assert_eq!(encode_run("日本語"), "&ZeVnLIqe-");
        for run in ["ö", "台北", "😀", "éèê"] {
            assert_eq!(decode(&encode_run(run)), run);
        }
    }
}
