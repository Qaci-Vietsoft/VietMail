//! Remote images in the reading pane: the "Ảnh từ xa" setting, the per-sender lists, and the
//! rules nothing overrides (email-messaging › Safe HTML Rendering).
//!
//! - Junk and decrypted messages never load remote images.
//! - "Không bao giờ hiện ảnh từ người gửi này" always counts: a forged sender can only lose
//!   images by it.
//! - "Luôn hiện ảnh từ người gửi này" counts only while the account's own server vouches for the
//!   sender (DKIM / DMARC pass in its `Authentication-Results`), so a stranger who writes a known
//!   sender's address into `From:` gets the setting's default instead. Policy after MailCraft's
//!   `reading/remote.rs`.

use vietmail_core_types::{AccountId, ErrorCode, ProviderKind};
use vietmail_model::sender_vouched;
use vietmail_ports::MessageRecord;

use crate::api::{CommandResult, RemoteImagesMode, RemoteImagesStatus, RemoteImagesView};
use crate::core::{Core, put_setting};

/// Senders whose images always show (lower-case addresses). The key predates the "never" list.
const ALWAYS: &str = "display/remote-images";
/// Senders whose images never show.
const NEVER: &str = "display/remote-images-never";

/// The `authserv-id` a provider always stamps on incoming mail, when the user set none.
fn provider_authserv_id(provider: ProviderKind) -> Option<&'static str> {
    match provider {
        ProviderKind::Gmail => Some("mx.google.com"),
        ProviderKind::Outlook | ProviderKind::Stalwart | ProviderKind::GenericImap => None,
    }
}

/// The decision, from the setting, the sender's list entry (`Some(true)` always, `Some(false)`
/// never) and whether the server vouches for the sender.
pub(crate) fn decide(mode: RemoteImagesMode, forbidden: bool, rule: Option<bool>, vouched: bool) -> RemoteImagesStatus {
    if forbidden {
        return RemoteImagesStatus::Never;
    }
    match (rule, mode) {
        (Some(false), _) => RemoteImagesStatus::SenderBlocked,
        (Some(true), _) if vouched => RemoteImagesStatus::Shown,
        (_, RemoteImagesMode::Always) => RemoteImagesStatus::Shown,
        (_, RemoteImagesMode::Ask) => RemoteImagesStatus::Ask,
    }
}

impl Core {
    /// Senders on the "always show" list.
    pub(crate) fn image_senders_always(&self, account: AccountId) -> Result<Vec<String>, ErrorCode> {
        Ok(self.setting(account, ALWAYS)?.unwrap_or_default())
    }

    /// The reading pane's decision for a message.
    pub(crate) fn remote_images_view(
        &self,
        account: AccountId,
        record: &MessageRecord,
        raw: &[u8],
        in_junk: bool,
        decrypted: bool,
    ) -> Result<RemoteImagesView, ErrorCode> {
        let sender = record.from.first();
        let address = sender.map(|f| f.addr.to_ascii_lowercase()).unwrap_or_default();
        let always = self.image_senders_always(account)?;
        let never: Vec<String> = self.setting(account, NEVER)?.unwrap_or_default();
        let rule = if never.contains(&address) {
            Some(false)
        } else if always.contains(&address) {
            Some(true)
        } else {
            None
        };
        let policy = self.security_policy(account)?;
        let authserv_id = policy.authserv_id.clone().or_else(|| {
            self.record(account).ok().and_then(|r| provider_authserv_id(r.provider)).map(str::to_owned)
        });
        let vouched = match (authserv_id, sender.and_then(vietmail_core_types::EmailAddress::domain)) {
            (Some(id), Some(domain)) => {
                let headers = vietmail_mime_codec::header_values(raw, "Authentication-Results");
                let refs: Vec<&str> = headers.iter().map(String::as_str).collect();
                sender_vouched(&refs, &id, &domain)
            }
            _ => false,
        };
        Ok(RemoteImagesView {
            status: decide(policy.remote_images, in_junk || decrypted, rule, vouched),
            sender_allowed: rule == Some(true),
            sender_vouched: vouched,
        })
    }

    /// `allow`: always show the sender's images; otherwise never. Either replaces the other.
    pub(crate) fn cmd_allow_remote_images(&self, account: AccountId, sender: &str, allow: bool) -> Result<CommandResult, ErrorCode> {
        let sender = sender.trim().to_ascii_lowercase();
        let mut always = self.image_senders_always(account)?;
        let mut never: Vec<String> = self.setting(account, NEVER)?.unwrap_or_default();
        always.retain(|s| *s != sender);
        never.retain(|s| *s != sender);
        if allow { &mut always } else { &mut never }.push(sender);
        self.commit(
            account,
            vec![put_setting(ALWAYS.into(), &always, Vec::new())?, put_setting(NEVER.into(), &never, Vec::new())?],
        )?;
        Ok(CommandResult::Done)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use RemoteImagesMode::{Always, Ask};
    use RemoteImagesStatus::{Never, SenderBlocked, Shown};

    #[test]
    fn default_asks_and_always_shows() {
        assert_eq!(decide(RemoteImagesMode::default(), false, None, false), RemoteImagesStatus::Ask);
        assert_eq!(decide(Always, false, None, false), Shown);
        assert_eq!(decide(Ask, false, None, true), RemoteImagesStatus::Ask);
    }

    #[test]
    fn an_allowed_sender_counts_only_when_vouched_for() {
        assert_eq!(decide(Ask, false, Some(true), true), Shown);
        assert_eq!(decide(Ask, false, Some(true), false), RemoteImagesStatus::Ask, "unauthenticated: unknown sender");
        assert_eq!(decide(Always, false, Some(true), false), Shown);
    }

    #[test]
    fn never_wins_and_junk_or_decrypted_wins_over_everything() {
        assert_eq!(decide(Always, false, Some(false), false), SenderBlocked);
        assert_eq!(decide(Always, false, Some(false), true), SenderBlocked);
        for mode in [Always, Ask] {
            for rule in [None, Some(true), Some(false)] {
                assert_eq!(decide(mode, true, rule, true), Never);
            }
        }
    }
}
