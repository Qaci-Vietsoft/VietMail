//! "Dọn thư" (Sweep) from the reading pane: counts what would move, asks once with that
//! number, then moves and offers "Hoàn tác" like "Xóa" does.

use eframe::egui;
use vietmail_core_types::{AccountId, EmailAddress, MailboxId, MailboxRole, MessageId, RuleId};
use vietmail_engine::{Command, CommandResult, Query, QueryResult};
use vietmail_model::SweepMode;

use super::{DesktopApp, FolderMove, Tag, UndoAction, folder_name};
use crate::bridge::Done;
use crate::icons::Icon;
use crate::widgets::{self, Kind};

/// A Sweep waiting for the user's "yes": what it moves and from where.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SweepAsk {
    pub(super) account: AccountId,
    pub(super) mailbox: MailboxId,
    pub(super) folder: String,
    pub(super) sender: EmailAddress,
    pub(super) mode: SweepMode,
    pub(super) to: MailboxId,
    /// How many messages move now (the engine's count when asked).
    pub(super) count: usize,
}

/// Why "Dọn thư" cannot run here, said instead of doing nothing.
pub(super) const NEEDS_FOLDER: &str =
    "Dọn thư chỉ làm trong một thư mục. Hãy mở thư mục chứa thư (ví dụ Hộp thư đến) rồi thử lại.";
pub(super) const NO_TRASH: &str = "Tài khoản này không có Thùng rác nên không dọn thư được.";
pub(super) const IN_TRASH: &str = "Thư đã ở Thùng rác.";
pub(super) const NO_SENDER: &str = "Thư này không có địa chỉ người gửi để dọn.";
pub(super) const NOTHING: &str = "Không có thư nào cần dọn.";

/// The question asked before a Sweep.
pub(super) fn question(ask: &SweepAsk) -> String {
    let who = ask.sender.name.as_deref().map(str::trim).filter(|n| !n.is_empty()).unwrap_or(&ask.sender.addr);
    let mut text = if ask.count == 0 {
        format!("Hiện không có thư nào từ {who} trong {}.", ask.folder)
    } else {
        format!("Chuyển {} thư từ {who} trong {} vào Thùng rác?", ask.count, ask.folder)
    };
    if ask.mode == SweepMode::MoveAllAndFuture {
        text.push_str(" Thư sau này của người gửi này cũng sẽ tự vào Thùng rác (tạo một quy tắc).");
    }
    text
}

/// The toast after a Sweep moved `n` messages.
pub(super) fn done_text(n: usize, rule: bool) -> String {
    match (n, rule) {
        (0, true) => "Đã tạo quy tắc: thư sau này của người gửi này sẽ vào Thùng rác.".to_owned(),
        (_, false) => format!("Đã chuyển {n} thư vào Thùng rác."),
        (_, true) => format!("Đã chuyển {n} thư vào Thùng rác và tạo quy tắc cho thư sau này."),
    }
}

impl DesktopApp {
    /// "Dọn thư › …" on `message`: asks the engine what would move, then
    /// [`Self::sweep_counted`] asks the user. Says why when it cannot run.
    pub(super) fn ask_sweep(&mut self, account: AccountId, message: MessageId, mode: SweepMode) {
        let Some(mailbox) = self.mailbox else {
            self.toast(NEEDS_FOLDER, false);
            return;
        };
        let Some(to) = self.mailboxes.iter().find(|m| m.record.role == Some(MailboxRole::Trash)).map(|m| m.record.id)
        else {
            self.toast(NO_TRASH, true);
            return;
        };
        if mailbox == to {
            self.toast(IN_TRASH, false);
            return;
        }
        let Some(sender) = self.records.get(&message).and_then(|r| r.from.first().cloned()) else {
            self.toast(NO_SENDER, false);
            return;
        };
        let folder =
            self.mailboxes.iter().find(|m| m.record.id == mailbox).map(|m| folder_name(&m.record)).unwrap_or_default();
        let ask = SweepAsk { account, mailbox, folder, sender: sender.clone(), mode, to, count: 0 };
        self.query(Tag::SweepTargets(Box::new(ask)), Query::SweepTargets { account, mailbox, sender, mode });
    }

    /// The engine counted the messages: ask, or say there is nothing to move.
    pub(super) fn sweep_counted(&mut self, mut ask: SweepAsk, messages: &[MessageId]) {
        if messages.is_empty() && ask.mode != SweepMode::MoveAllAndFuture {
            self.toast(NOTHING, false);
            return;
        }
        ask.count = messages.len();
        self.pending_sweep = Some(ask);
    }

    /// Runs the confirmed Sweep.
    pub(super) fn confirm_sweep(&mut self, ask: SweepAsk) {
        let SweepAsk { account, mailbox, sender, mode, to, .. } = ask;
        self.close_reader();
        self.command(Tag::Swept { account, from: mailbox, to }, Command::Sweep { account, mailbox, sender, mode, to });
    }

    /// The Sweep moved `messages` from `from` into `to`: "Hoàn tác" puts them back (and drops
    /// the rule it saved for later mail).
    pub(super) fn swept(
        &mut self,
        account: AccountId,
        from: MailboxId,
        to: MailboxId,
        messages: &[MessageId],
        rule: Option<RuleId>,
    ) {
        for &message in messages {
            self.remove_from_reader(message);
        }
        self.dirty = true;
        let text = done_text(messages.len(), rule.is_some());
        if messages.is_empty() && rule.is_none() {
            self.toast(NOTHING, false);
            return;
        }
        let moves = messages.iter().map(|&message| FolderMove { message, from, to }).collect();
        self.undo_toast(text, UndoAction::Sweep { account, moves, rule });
    }

    /// "Hoàn tác" of a Sweep: every message back in its folder, the rule (if any) removed.
    pub(super) fn undo_sweep(&mut self, action: &UndoAction) {
        let UndoAction::Sweep { account, moves, rule } = action else { return };
        self.toasts.retain(|t| t.undo.as_ref() != Some(action));
        let account = *account;
        for m in moves {
            self.changed("", None, Command::MoveMessage { account, message: m.message, from: m.to, to: m.from });
        }
        if let Some(rule) = *rule {
            self.bridge.run(Tag::Changed { toast: String::new(), reread: None }, move |host| async move {
                let engine = host.engine();
                let QueryResult::Rules { mut rules } = engine.query(Query::Rules { account }).await? else {
                    return Ok(Done::Command(CommandResult::Done));
                };
                rules.retain(|r| r.id != rule);
                engine.execute(Command::SaveRules { account, rules }).await.map(Done::Command)
            });
        }
        self.toast("Đã hoàn tác.", false);
    }

    /// "Dọn thư?": asked once, with how many messages move.
    pub(super) fn sweep_dialog(&mut self, ctx: &egui::Context) {
        let Some(ask) = self.pending_sweep.clone() else { return };
        let mut decision = None;
        let screen = ctx.content_rect();
        let max_w = (screen.width() - 24.0).clamp(260.0, 420.0);
        egui::Window::new("Dọn thư?")
            .collapsible(false)
            .resizable(false)
            .constrain_to(screen.shrink(8.0))
            .max_width(max_w)
            .show(ctx, |ui| {
                ui.add(egui::Label::new(question(&ask)).wrap());
                ui.label(egui::RichText::new("Có thể Hoàn tác ngay sau khi dọn.").weak());
                ui.horizontal_wrapped(|ui| {
                    let label = if ask.count == 0 { "Tạo quy tắc" } else { "Chuyển vào Thùng rác" };
                    if widgets::button(ui, Kind::Danger, Some(Icon::Trash), label, 32.0).clicked() {
                        decision = Some(true);
                    }
                    if widgets::button(ui, Kind::Secondary, None, "Hủy", 32.0).clicked() {
                        decision = Some(false);
                    }
                });
            });
        match decision {
            Some(true) => {
                self.pending_sweep = None;
                self.confirm_sweep(ask);
            }
            Some(false) => self.pending_sweep = None,
            None => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask(count: usize, mode: SweepMode) -> SweepAsk {
        SweepAsk {
            account: AccountId::new(),
            mailbox: MailboxId::new(),
            folder: "Hộp thư đến".into(),
            sender: EmailAddress::with_name("Cửa hàng", "deal@shop.example"),
            mode,
            to: MailboxId::new(),
            count,
        }
    }

    #[test]
    fn the_question_says_how_many_move_and_about_the_rule() {
        assert_eq!(question(&ask(3, SweepMode::MoveAll)), "Chuyển 3 thư từ Cửa hàng trong Hộp thư đến vào Thùng rác?");
        let future = question(&ask(2, SweepMode::MoveAllAndFuture));
        assert!(future.starts_with("Chuyển 2 thư") && future.contains("tạo một quy tắc"), "{future}");
        let none = question(&ask(0, SweepMode::MoveAllAndFuture));
        assert!(none.starts_with("Hiện không có thư nào từ Cửa hàng"), "{none}");
        let mut nameless = ask(1, SweepMode::KeepLatest);
        nameless.sender = EmailAddress::new("deal@shop.example");
        assert!(question(&nameless).contains("từ deal@shop.example"));
    }

    #[test]
    fn the_toast_counts_what_moved() {
        assert_eq!(done_text(1, false), "Đã chuyển 1 thư vào Thùng rác.");
        assert!(done_text(4, true).contains("tạo quy tắc"));
        assert!(done_text(0, true).starts_with("Đã tạo quy tắc"));
    }
}
