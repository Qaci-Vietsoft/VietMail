//! IMAP ACL rights (RFC 4314) → [`MailboxRights`], so a shared mailbox granted read-only on the
//! server is read-only in the client too (shared-mailbox spec, Permission Enforcement).

use vietmail_ports::MailboxRights;

/// Maps a `MYRIGHTS` string. `d` is the RFC 2086 legacy right for delete (= `t` + `e`).
#[must_use]
pub fn rights_from_acl(rights: &str) -> MailboxRights {
    let has = |c: char| rights.contains(c);
    MailboxRights {
        may_read_items: has('r'),
        may_add_items: has('i'),
        may_remove_items: has('t') || has('d'),
        may_set_keywords: has('w'),
        may_submit: has('p'),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_only_grant_maps_to_no_write_rights() {
        let r = rights_from_acl("lrs");
        assert!(r.may_read_items);
        assert!(!r.may_add_items && !r.may_remove_items && !r.may_set_keywords && !r.may_submit);
        assert_eq!(rights_from_acl("lrswipkxtecdap"), MailboxRights::OWNER);
    }
}
