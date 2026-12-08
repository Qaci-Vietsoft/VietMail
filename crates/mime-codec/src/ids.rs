//! Message-ID validation and the hostile-header bounds on `References` / `In-Reply-To`.

use vietmail_core_types::MessageId;

/// At most this many `References` are kept (the most recent ones).
pub const MAX_REFERENCES: usize = 32;
/// Longest Message-ID accepted, in bytes (RFC 5322 line limit).
pub const MAX_MSG_ID_LEN: usize = 998;

/// Whether `id` (without angle brackets) is safe to keep and to echo into a header:
/// non-empty, at most 998 bytes, printable ASCII, no whitespace or angle brackets (which would
/// otherwise let a hostile id inject header text).
#[must_use]
pub fn is_valid_msg_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_MSG_ID_LEN
        && id.bytes().all(|b| (0x21..=0x7e).contains(&b) && b != b'<' && b != b'>')
}

/// A fresh Message-ID (without brackets) for a message sent from `domain`.
#[must_use]
pub fn new_message_id(domain: &str) -> String {
    let domain = domain.trim();
    let domain =
        if !domain.is_empty() && is_valid_msg_id(domain) && !domain.contains('@') { domain } else { "localhost" };
    format!("{}@{domain}", MessageId::new())
}

/// Keeps valid ids only, then the most recent `max` of them.
pub(crate) fn keep_last_valid(ids: impl IntoIterator<Item = String>, max: usize) -> Vec<String> {
    let valid: Vec<String> = ids.into_iter().filter(|id| is_valid_msg_id(id)).collect();
    let skip = valid.len().saturating_sub(max);
    valid.into_iter().skip(skip).collect()
}

/// RFC 5322 §3.6.4 trimming for an outgoing `References`: keep the thread root (first) and the
/// most recent ones, at most [`MAX_REFERENCES`] in all.
pub(crate) fn trim_references(mut refs: Vec<String>) -> Vec<String> {
    refs.retain(|r| is_valid_msg_id(r));
    if refs.len() <= MAX_REFERENCES {
        return refs;
    }
    let mut out = Vec::with_capacity(MAX_REFERENCES);
    let mut it = refs.into_iter();
    out.extend(it.next());
    let rest: Vec<String> = it.collect();
    let skip = rest.len().saturating_sub(MAX_REFERENCES - 1);
    out.extend(rest.into_iter().skip(skip));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hostile_ids_are_rejected() {
        assert!(is_valid_msg_id("msg-1@example"));
        for bad in ["", "a b@x", "x>\r\nBcc: evil@x", "<x@y>", "thư@x"] {
            assert!(!is_valid_msg_id(bad), "{bad:?}");
        }
        assert!(!is_valid_msg_id(&"a".repeat(999)));
        assert!(is_valid_msg_id(&"a".repeat(998)));
    }

    #[test]
    fn keeps_the_last_32_valid_ids() {
        let ids: Vec<String> = (0..500).map(|i| format!("{i}@x")).collect();
        let kept = keep_last_valid(ids, MAX_REFERENCES);
        assert_eq!(kept.len(), 32);
        assert_eq!(kept.first().unwrap(), "468@x");
        assert_eq!(kept.last().unwrap(), "499@x");
    }

    #[test]
    fn outgoing_references_keep_root_and_most_recent() {
        let refs: Vec<String> = (0..40).map(|i| format!("{i}@x")).collect();
        let t = trim_references(refs);
        assert_eq!(t.len(), MAX_REFERENCES);
        assert_eq!(t[0], "0@x");
        assert_eq!(t[1], "9@x");
        assert_eq!(t[31], "39@x");
    }

    #[test]
    fn generated_ids_are_valid_and_fall_back_on_bad_domains() {
        assert!(new_message_id("company.example").ends_with("@company.example"));
        assert!(new_message_id("bad domain").ends_with("@localhost"));
        assert!(is_valid_msg_id(&new_message_id("x")));
    }
}
