//! Remote images in the reading pane: the bar of a message whose images wait ("Hỏi trước khi
//! hiện", or a sender the user never wants images from), the "Ảnh từ xa" items of the message
//! menu, and this session's per-message choice ("Hiện ảnh" once, "Ẩn ảnh trong thư này").
//!
//! The engine decides what may load ([`RemoteImagesView`]); this module only lets the user
//! narrow it, or widen it for one message. Junk and decrypted messages ([`RemoteImagesStatus::Never`])
//! never load, whatever is clicked here.

use eframe::egui::{Context, Id, Ui};
use vietmail_core_types::{DisplayBlock, ImageSource, MessageId};
use vietmail_engine::{MessageView, RemoteImagesStatus, RemoteImagesView};

use super::ReadIntent;
use crate::icons::Icon;
use crate::theme::Tone;
use crate::widgets;

/// This session's choice for one message: `true` show its images, `false` hide them.
fn choice_id(message: MessageId) -> Id {
    Id::unique(("remote-images-choice", message))
}

fn choice(ctx: &Context, message: MessageId) -> Option<bool> {
    ctx.data(|d| d.get_temp::<bool>(choice_id(message)))
}

fn set_choice(ctx: &Context, message: MessageId, show: Option<bool>) {
    ctx.data_mut(|d| match show {
        Some(show) => {
            d.insert_temp(choice_id(message), show);
        }
        None => {
            d.remove::<bool>(choice_id(message));
        }
    });
}

/// Whether the message's remote images load: the engine's decision, then this session's choice.
/// A message in Junk or with a decrypted part never loads them.
#[must_use]
pub(super) fn loads(status: RemoteImagesStatus, session: Option<bool>) -> bool {
    match status {
        RemoteImagesStatus::Never => false,
        RemoteImagesStatus::Shown => session != Some(false),
        RemoteImagesStatus::Ask | RemoteImagesStatus::SenderBlocked => session == Some(true),
    }
}

/// [`loads`] for a message on screen.
pub(super) fn loads_now(ctx: &Context, message: MessageId, view: &MessageView) -> bool {
    loads(view.remote_images.status, choice(ctx, message))
}

/// Whether the message has any remote image.
#[must_use]
pub(super) fn has_remote(blocks: &[DisplayBlock]) -> bool {
    let mut stack: Vec<&DisplayBlock> = blocks.iter().collect();
    while let Some(b) = stack.pop() {
        match b {
            DisplayBlock::Image(img) if matches!(img.source, ImageSource::Remote { .. }) => return true,
            DisplayBlock::Quote { blocks } => stack.extend(blocks),
            DisplayBlock::List { items, .. } => stack.extend(items.iter().flat_map(|i| &i.blocks)),
            DisplayBlock::Table { rows } => stack.extend(rows.iter().flatten().flatten()),
            _ => {}
        }
    }
    false
}

/// What the bar says, when the images of a message are not loading and the user can change it.
#[must_use]
pub(super) fn bar_text(view: RemoteImagesView, session: Option<bool>) -> Option<&'static str> {
    if loads(view.status, session) {
        return None;
    }
    match view.status {
        RemoteImagesStatus::Ask if view.sender_allowed && !view.sender_vouched => {
            Some("Ảnh từ xa đang ẩn: chưa xác thực được người gửi này, nên lựa chọn \"luôn hiện\" chưa áp dụng.")
        }
        RemoteImagesStatus::Ask => Some("Ảnh từ xa đang ẩn để người gửi không biết bạn đã mở thư."),
        RemoteImagesStatus::SenderBlocked => Some("Bạn đã chọn không bao giờ hiện ảnh từ người gửi này."),
        RemoteImagesStatus::Shown => Some("Đã ẩn ảnh trong thư này."),
        RemoteImagesStatus::Never => None,
    }
}

/// The bar above the message card, when its remote images are held back.
pub(super) fn bar(ui: &mut Ui, message: MessageId, view: &MessageView, ask: &mut impl FnMut(ReadIntent)) {
    if !has_remote(&view.blocks) {
        return;
    }
    let ctx = ui.ctx().clone();
    let session = choice(&ctx, message);
    let Some(text) = bar_text(view.remote_images, session) else { return };
    widgets::banner(ui, Tone::Info, Some(Icon::Image), |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.label(text);
            if ui.small_button("Hiện ảnh").clicked() {
                set_choice(&ctx, message, Some(true));
            }
            let status = view.remote_images.status;
            if status != RemoteImagesStatus::Shown
                && !(view.remote_images.sender_allowed && status == RemoteImagesStatus::Ask)
                && ui.small_button("Luôn hiện ảnh từ người gửi này").clicked()
            {
                set_choice(&ctx, message, Some(true));
                ask(ReadIntent::SenderImages { allow: true });
            }
        });
    });
}

/// The "Ảnh từ xa" items of the message menu.
pub(super) fn menu_items(ui: &mut Ui, message: MessageId, view: &MessageView, ask: &mut impl FnMut(ReadIntent)) {
    let status = view.remote_images.status;
    if status == RemoteImagesStatus::Never || !has_remote(&view.blocks) {
        return;
    }
    let ctx = ui.ctx().clone();
    let shown = loads(status, choice(&ctx, message));
    ui.separator();
    let label = if shown { "Ẩn ảnh trong thư này" } else { "Hiện ảnh trong thư này" };
    if widgets::menu_item(ui, Icon::Image, label).clicked() {
        set_choice(&ctx, message, Some(!shown));
    }
    if !view.remote_images.sender_allowed
        && widgets::menu_item(ui, Icon::Image, "Luôn hiện ảnh từ người gửi này").clicked()
    {
        set_choice(&ctx, message, Some(true));
        ask(ReadIntent::SenderImages { allow: true });
    }
    if status != RemoteImagesStatus::SenderBlocked
        && widgets::menu_item(ui, Icon::Close, "Không bao giờ hiện ảnh từ người gửi này").clicked()
    {
        set_choice(&ctx, message, None);
        ask(ReadIntent::SenderImages { allow: false });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vietmail_core_types::{ImageBlock, ImageState};
    use RemoteImagesStatus::{Ask, Never, SenderBlocked, Shown};

    fn view(status: RemoteImagesStatus, sender_allowed: bool, sender_vouched: bool) -> RemoteImagesView {
        RemoteImagesView { status, sender_allowed, sender_vouched }
    }

    #[test]
    fn shown_by_default_hidden_on_request() {
        assert!(loads(Shown, None));
        assert!(!loads(Shown, Some(false)), "Ẩn ảnh trong thư này");
        assert_eq!(bar_text(view(Shown, false, false), None), None, "no bar when images show");
        assert_eq!(bar_text(view(Shown, false, false), Some(false)), Some("Đã ẩn ảnh trong thư này."));
    }

    #[test]
    fn ask_shows_the_bar_until_shown_once() {
        assert!(!loads(Ask, None));
        assert!(bar_text(view(Ask, false, false), None).is_some_and(|t| t.starts_with("Ảnh từ xa đang ẩn")));
        assert!(loads(Ask, Some(true)), "Hiện ảnh");
        assert_eq!(bar_text(view(Ask, false, false), Some(true)), None);
        assert!(!loads(SenderBlocked, None) && loads(SenderBlocked, Some(true)));
    }

    #[test]
    fn an_unauthenticated_allowed_sender_is_explained() {
        assert!(bar_text(view(Ask, true, false), None).is_some_and(|t| t.contains("chưa xác thực")));
    }

    #[test]
    fn junk_and_decrypted_never_load_whatever_is_clicked() {
        for session in [None, Some(true), Some(false)] {
            assert!(!loads(Never, session));
            assert_eq!(bar_text(view(Never, true, true), session), None);
        }
    }

    #[test]
    fn remote_images_are_found_inside_quotes() {
        let remote = DisplayBlock::Image(ImageBlock {
            source: ImageSource::Remote { url: "https://a.example/x.png".into() },
            alt: None,
            state: ImageState::Blocked,
        });
        assert!(has_remote(&[DisplayBlock::Quote { blocks: vec![remote] }]));
        assert!(!has_remote(&[]));
    }
}
