//! Reply / Reply All header and recipient rules (email-messaging › Compose, Reply, Reply All).

use vietmail_core_types::EmailAddress;

use crate::ParsedMessage;
use crate::ids::trim_references;

/// Which reply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplyMode {
    Reply,
    ReplyAll,
}

/// Everything a reply draft inherits from the original.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplySeed {
    pub to: Vec<EmailAddress>,
    pub cc: Vec<EmailAddress>,
    pub subject: String,
    /// The original's `Message-ID`.
    pub in_reply_to: Option<String>,
    /// The original's `References` (or `In-Reply-To`) followed by its `Message-ID`.
    pub references: Vec<String>,
    /// The original text, each line prefixed with `> ` (the attribution line is the
    /// frontend's, in the user's language).
    pub quoted_text: String,
}

/// Computes a reply.
///
/// - Replies go to `Reply-To` when present, else to `From`.
/// - Reply All adds the original `To` and keeps `Cc`.
/// - The account's own addresses (`own`) are never addressed, and nobody appears twice.
/// - Replying to one's own sent message goes to its original recipients.
#[must_use]
pub fn reply_seed(original: &ParsedMessage, own: &[EmailAddress], mode: ReplyMode) -> ReplySeed {
    let is_own = |a: &EmailAddress| own.iter().any(|o| o.same_mailbox(a));
    let mut primary: Vec<EmailAddress> =
        if original.reply_to.is_empty() { original.from.clone() } else { original.reply_to.clone() };
    if !primary.is_empty() && primary.iter().all(is_own) {
        primary = original.to.clone();
    }

    let mut to = Vec::new();
    let mut cc = Vec::new();
    let mut seen: Vec<EmailAddress> = Vec::new();
    let mut push = |list: &mut Vec<EmailAddress>, a: &EmailAddress| {
        if !is_own(a) && !seen.iter().any(|s| s.same_mailbox(a)) {
            seen.push(a.clone());
            list.push(a.clone());
        }
    };
    for a in &primary {
        push(&mut to, a);
    }
    if mode == ReplyMode::ReplyAll {
        for a in &original.to {
            push(&mut to, a);
        }
        for a in &original.cc {
            push(&mut cc, a);
        }
    }
    if to.is_empty() {
        // A note to self: keep the original sender rather than an empty draft.
        to = primary;
    }

    let mut references =
        if original.references.is_empty() { original.in_reply_to.clone() } else { original.references.clone() };
    if let Some(id) = &original.message_id
        && references.last() != Some(id)
    {
        references.push(id.clone());
    }

    ReplySeed {
        to,
        cc,
        subject: prefixed_subject(original.subject.as_deref(), "Re: ", &["re:"]),
        in_reply_to: original.message_id.clone(),
        references: trim_references(references),
        quoted_text: original.text_body.as_deref().map(quote_text).unwrap_or_default(),
    }
}

/// `> `-quotes every line of `text`.
#[must_use]
pub fn quote_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + text.len() / 16);
    for line in text.lines() {
        out.push('>');
        if !line.starts_with('>') {
            out.push(' ');
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

/// Adds `prefix` unless the subject already starts with one of `existing` (case-insensitive).
pub(crate) fn prefixed_subject(subject: Option<&str>, prefix: &str, existing: &[&str]) -> String {
    let s = subject.unwrap_or_default().trim();
    let already = existing.iter().any(|p| s.get(..p.len()).is_some_and(|head| head.eq_ignore_ascii_case(p)));
    if already { s.to_owned() } else { format!("{prefix}{s}") }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subject_prefix_is_not_repeated() {
        assert_eq!(prefixed_subject(Some("Kế hoạch Q4"), "Re: ", &["re:"]), "Re: Kế hoạch Q4");
        assert_eq!(prefixed_subject(Some("RE: Kế hoạch"), "Re: ", &["re:"]), "RE: Kế hoạch");
        assert_eq!(prefixed_subject(None, "Re: ", &["re:"]), "Re: ");
        // Multi-byte first characters must not break the prefix check.
        assert_eq!(prefixed_subject(Some("Đơn"), "Re: ", &["re:"]), "Re: Đơn");
    }

    #[test]
    fn quoting_prefixes_every_line() {
        assert_eq!(quote_text("a\n> b\n"), "> a\n>> b\n");
    }
}
