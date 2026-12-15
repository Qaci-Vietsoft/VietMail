//! Immersive reading and cursor insertion over the normal message and draft contracts.

use vietmail_core_types::{
    AccountId, DictationTarget, DraftId, EntityKind, ErrorCode, ImmersiveReaderDocument, InputField, MessageId,
    RequiredCapability,
};
use vietmail_ports::SpeechEngine;

use crate::api::CommandResult;
use crate::core::Core;

/// Inserts one recognition at a Unicode scalar offset in the committed editor buffer.
/// Hypotheses always use the same buffer and anchor, so only the previous preview is replaced.
/// The returned cursor advances only when the phrase is final.
///
/// # Errors
/// `invalid_input { dictation_cursor }` when the offset is outside the buffer.
pub fn insert_dictation(
    original: &str,
    cursor_char: usize,
    text: &str,
    is_final: bool,
) -> Result<(String, usize), ErrorCode> {
    let mut boundaries = original.char_indices().map(|(byte, _)| byte).chain(std::iter::once(original.len()));
    let byte = boundaries.nth(cursor_char).ok_or(ErrorCode::InvalidInput { field: InputField::DictationCursor })?;
    let mut result = original.to_owned();
    result.insert_str(byte, text);
    let cursor = if is_final { cursor_char + text.chars().count() } else { cursor_char };
    Ok((result, cursor))
}

impl Core {
    pub(crate) fn speech(&self, capability: RequiredCapability) -> Result<&dyn SpeechEngine, ErrorCode> {
        self.speech.as_deref().ok_or(ErrorCode::CapabilityMissing { capability })
    }

    pub(crate) fn speech_control(
        &self,
        capability: RequiredCapability,
        operation: impl FnOnce(&dyn SpeechEngine) -> Result<(), ErrorCode>,
    ) -> Result<CommandResult, ErrorCode> {
        let speech = self.speech(capability)?;
        self.blocking(|| operation(speech))?;
        Ok(CommandResult::Done)
    }

    pub(crate) fn immersive_document(
        &self,
        account: AccountId,
        message: MessageId,
    ) -> Result<ImmersiveReaderDocument, ErrorCode> {
        let record = self.message(account, message)?;
        let body = record.body.ok_or(ErrorCode::NotFound { entity: EntityKind::Blob })?;
        let raw = self.read_blob(account, &body)?;
        let view = self.read_view(account, message, &raw, crate::crypto::ReadMode::Query)?;
        Ok(ImmersiveReaderDocument {
            text: vietmail_html_blocks::blocks_plain_text(&view.blocks),
            config: Default::default(),
        })
    }

    pub(crate) fn apply_dictation(
        &self,
        account: AccountId,
        draft: DraftId,
        target: DictationTarget,
        cursor_char: usize,
        text: &str,
        is_final: bool,
    ) -> Result<CommandResult, ErrorCode> {
        let draft = self.draft(account, draft)?;
        if draft.outbox.is_some() {
            return Err(ErrorCode::InvalidTransition { from: "outbox".into(), to: "draft".into() });
        }
        let original = match target {
            DictationTarget::Subject => &draft.content.subject,
            DictationTarget::Body => &draft.content.text,
        };
        let (text, cursor_char) = insert_dictation(original, cursor_char, text, is_final)?;
        Ok(CommandResult::DictationApplied { text, cursor_char })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unicode_hypotheses_replace_only_the_preview() {
        let original = "Gửi anh";
        assert_eq!(insert_dictation(original, 4, "tô", false).unwrap(), ("Gửi tôanh".into(), 4));
        assert_eq!(insert_dictation(original, 4, "tôi ", false).unwrap(), ("Gửi tôi anh".into(), 4));
        let (committed, cursor) = insert_dictation(original, 4, "tôi ", true).unwrap();
        assert_eq!(committed, "Gửi tôi anh");
        assert_eq!(cursor, 8);
        assert_eq!(insert_dictation(&committed, cursor, "và ", true).unwrap().0, "Gửi tôi và anh");
    }

    #[test]
    fn cursor_can_reach_both_ends_and_checks_bounds() {
        assert_eq!(insert_dictation("Đ", 0, "á", true).unwrap(), ("áĐ".into(), 1));
        assert_eq!(insert_dictation("Đ", 1, "á", true).unwrap(), ("Đá".into(), 2));
        assert_eq!(
            insert_dictation("Đ", 2, "á", true),
            Err(ErrorCode::InvalidInput { field: InputField::DictationCursor })
        );
    }
}
