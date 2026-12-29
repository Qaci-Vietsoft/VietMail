//! "Viết cùng AI" in the compose window (Ctrl+J, or "…" › "Viết cùng AI").
//!
//! A small box over the toolbar takes the user's request; Enter sends it, with what the box
//! names, to the account's provider (an API key, or Claude Code signed in on this machine) and
//! never sends the mail. The answer goes straight into the mail as it arrives: it fills an empty
//! draft, replaces the selected part, or replaces the new text. The quoted history is never
//! touched. A request typed next revises the last answer; "Hoàn tác" takes each answer back,
//! "Thử lại" asks the same request again and "Giữ" closes the box. Nothing outlives the box.

use std::time::Duration;

use eframe::egui::{self, RichText};
use tokio::sync::watch;
use tokio::task::AbortHandle;
use vietmail_core_types::{AccountId, AiComposeMode, AiLanguage, DraftId, MAX_AI_REQUEST_CHARS};
use vietmail_engine::Command;
use vietmail_host::ai_cli::{AiStream, AiTask};

use crate::ai::ActiveProvider;
use crate::icons::{self, Icon};
use crate::texts;
use crate::theme::{self, Palette, Tone};
use crate::widgets::{self, Kind};

/// "…" › this item; Ctrl+J (⌘J on macOS) does the same.
#[cfg(not(target_os = "macos"))]
pub const MENU: &str = "Viết cùng AI (Ctrl+J)";
#[cfg(target_os = "macos")]
pub const MENU: &str = "Viết cùng AI (⌘J)";
const TITLE: &str = "Viết cùng AI";
const HINT: &str = "Bạn muốn viết gì? Ví dụ: trả lời đồng ý, lịch sự";
const SELECTION: &str = "Sửa phần bạn đã chọn.";
const NO_PROVIDER: &str = "Chưa bật Trợ lý AI. Mở Cài đặt › Trợ lý AI để bật.";
const ENCRYPTED: &str = "Thư sẽ được mã hóa nên không gửi nội dung tới AI.";
const EDITED: &str = "Bạn đã sửa thư nên AI dừng lại. Nội dung của bạn được giữ nguyên.";
const NEXT: &str = "Đã viết vào thư. Gõ tiếp để sửa (ví dụ: ngắn hơn).";

/// The request is too long.
fn too_long() -> String {
    format!("Yêu cầu quá dài (tối đa {MAX_AI_REQUEST_CHARS} ký tự).")
}

/// What a request changes in the text written (`range`: characters, end excluded).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Target {
    pub mode: AiComposeMode,
    pub range: (usize, usize),
}

/// Byte offset of character `index` (the end when past it).
fn byte_at(text: &str, index: usize) -> usize {
    text.char_indices().nth(index).map_or(text.len(), |(at, _)| at)
}

/// The characters `range` of `text`.
fn chars(text: &str, (start, end): (usize, usize)) -> &str {
    text.get(byte_at(text, start)..byte_at(text, end)).unwrap_or_default()
}

/// What a request changes: everything when nothing is written yet (write) or nothing is picked
/// (revise); else the user's selection, or the last answer still unchanged in the text.
#[must_use]
pub fn target(text: &str, selection: Option<(usize, usize)>, last_answer: Option<(usize, usize)>) -> Target {
    let count = text.chars().count();
    if text.trim().is_empty() {
        return Target { mode: AiComposeMode::Write, range: (0, count) };
    }
    let fits = |(start, end): &(usize, usize)| start < end && *end <= count;
    let picked = selection.filter(fits).or_else(|| last_answer.filter(fits));
    match picked {
        Some(range) if !chars(text, range).trim().is_empty() && chars(text, range).trim() != text.trim() => {
            Target { mode: AiComposeMode::Selection, range }
        }
        _ => Target { mode: AiComposeMode::Revise, range: (0, count) },
    }
}

/// `before` with the target replaced by `answer`, and where the answer is now (characters). A
/// replaced selection keeps the spaces and line breaks around it.
#[must_use]
pub fn splice(before: &str, target: Target, answer: &str) -> (String, (usize, usize)) {
    let (start, end) = (byte_at(before, target.range.0), byte_at(before, target.range.1));
    let head = before.get(..start).unwrap_or_default();
    let part = before.get(start..end).unwrap_or_default();
    let tail = before.get(end..).unwrap_or_default();
    let (lead, trail) = if target.mode == AiComposeMode::Selection {
        let lead = part.get(..part.len() - part.trim_start().len()).unwrap_or_default();
        let trail = part.get(part.trim_end().len()..).unwrap_or_default();
        (lead, trail)
    } else {
        ("", "")
    };
    let answer = answer.trim();
    let at = head.chars().count() + lead.chars().count();
    (format!("{head}{lead}{answer}{trail}{tail}"), (at, at + answer.chars().count()))
}

/// A request the user sent: the app saves the draft's latest content, then runs
/// [`AssistJob::command`] and hands the answer to `Compose::assist_done` with `request`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssistJob {
    pub request: u64,
    pub account: AccountId,
    pub draft: DraftId,
    pub ask: String,
    /// The part to change, when only a part is.
    pub selection: Option<String>,
    pub provider: ActiveProvider,
}

impl AssistJob {
    #[must_use]
    pub fn command(&self) -> Command {
        Command::ComposeWithAi {
            account: self.account,
            draft: self.draft,
            request: self.ask.clone(),
            selection: self.selection.clone(),
            language: AiLanguage::Vietnamese,
        }
    }
}

/// The request being answered.
#[derive(Debug)]
struct Running {
    request: u64,
    ask: String,
    /// The text before the request, and what it changes.
    before: String,
    target: Target,
    /// The text as last written here (the user edited it when it differs).
    shown: String,
    task: Option<AbortHandle>,
}

/// One answer put into the mail ("Hoàn tác" takes it back while the text is still `after`).
#[derive(Debug, Clone, PartialEq, Eq)]
struct Change {
    before: String,
    after: String,
    /// Where the answer is in `after` (characters).
    at: (usize, usize),
    ask: String,
    target: Target,
}

/// Where the box is used: the draft, and what the box says is sent with the request.
#[derive(Debug, Clone, Copy)]
pub struct AssistEnv {
    pub account: AccountId,
    pub draft: DraftId,
    /// The mail will be encrypted: nothing is sent.
    pub encrypted: bool,
    /// The draft answers or forwards a mail, which goes along as context.
    pub replying: bool,
}

/// "Viết cùng AI" of one compose window.
#[derive(Debug, Default)]
pub struct ComposeAssist {
    /// The account's provider (`None`: none set up, or one that only answers in the settings).
    provider: Option<ActiveProvider>,
    open: bool,
    /// Put the keyboard focus in the box next frame.
    focus: bool,
    input: String,
    last: u64,
    queued: Option<AssistJob>,
    running: Option<Running>,
    /// Claude Code's answer as it arrives, and the stream position before the request.
    stream: Option<(watch::Receiver<AiStream>, u64)>,
    changes: Vec<Change>,
    /// What to tell the user (`true`: an error).
    note: Option<(String, bool)>,
}

impl ComposeAssist {
    /// The account's provider now. A request made for another provider is stopped and the text
    /// it was writing put back.
    pub fn offer(&mut self, provider: Option<&ActiveProvider>, text: &mut String) {
        if self.provider.as_ref() == provider {
            return;
        }
        self.provider = provider.cloned();
        self.queued = None;
        if self.running.is_some() {
            self.stop(text);
            self.note = Some((texts::ai::STALE.to_owned(), true));
        }
    }

    /// "Viết cùng AI" can be asked (a provider ready).
    #[must_use]
    pub fn offered(&self) -> bool {
        self.provider.is_some()
    }

    /// Opens the box with the focus in it (Ctrl+J, the menu).
    pub fn open(&mut self) {
        self.open = true;
        self.focus = true;
    }

    #[must_use]
    pub fn is_open(&self) -> bool {
        self.open
    }

    /// A request is waiting to run or being answered.
    #[must_use]
    pub fn busy(&self) -> bool {
        self.queued.is_some() || self.running.is_some()
    }

    /// Closes the box: a request running stops (its text taken back); the answers stay.
    pub fn close(&mut self, text: &mut String) {
        self.stop(text);
        self.open = false;
        self.input.clear();
        self.changes.clear();
        self.note = None;
    }

    /// Where the last answer is, while the text is still as it left it.
    fn last_answer(&self, text: &str) -> Option<(usize, usize)> {
        self.changes.last().filter(|c| c.after == text).map(|c| c.at)
    }

    /// The user pressed Enter with `ask` over the text written `text` and the body's
    /// `selection`.
    pub fn send(&mut self, ask: &str, text: &str, selection: Option<(usize, usize)>, env: &AssistEnv) {
        let ask = ask.trim();
        if ask.is_empty() || self.busy() {
            return;
        }
        if self.provider.is_none() {
            self.note = Some((NO_PROVIDER.to_owned(), true));
        } else if env.encrypted {
            self.note = Some((ENCRYPTED.to_owned(), true));
        } else if ask.chars().count() > MAX_AI_REQUEST_CHARS {
            self.note = Some((too_long(), true));
        } else {
            let target = target(text, selection, self.last_answer(text));
            self.launch(ask, text, target, env);
        }
    }

    fn launch(&mut self, ask: &str, before: &str, target: Target, env: &AssistEnv) {
        let Some(provider) = self.provider.clone() else { return };
        self.last = self.last.wrapping_add(1);
        self.note = None;
        let selection = (target.mode == AiComposeMode::Selection).then(|| chars(before, target.range).to_owned());
        self.queued = Some(AssistJob {
            request: self.last,
            account: env.account,
            draft: env.draft,
            provider: provider.clone(),
            ask: ask.to_owned(),
            selection,
        });
        self.running = Some(Running {
            request: self.last,
            ask: ask.to_owned(),
            before: before.to_owned(),
            target,
            shown: before.to_owned(),
            task: None,
        });
    }

    /// The request for the app to run (once).
    pub fn take_job(&mut self) -> Option<AssistJob> {
        self.queued.take()
    }

    /// Follow Claude Code's answer as it arrives (before the request starts).
    pub fn follow(&mut self, stream: watch::Receiver<AiStream>) {
        let since = stream.borrow().seq;
        self.stream = Some((stream, since));
    }

    /// The engine task of `request`, so "Dừng" can stop it.
    pub fn started(&mut self, request: u64, task: AbortHandle) {
        match &mut self.running {
            Some(run) if run.request == request => run.task = Some(task),
            _ => task.abort(),
        }
    }

    /// Stops the request running and puts back the text it was writing (unless the user
    /// edited it meanwhile).
    pub fn stop(&mut self, text: &mut String) {
        self.queued = None;
        self.stream = None;
        if let Some(run) = self.running.take() {
            if let Some(task) = run.task {
                task.abort();
            }
            if *text == run.shown {
                *text = run.before;
            }
        }
    }

    /// Writes what arrived so far into `text`; `true` when it changed. An edit by the user
    /// meanwhile stops the request and keeps their text.
    pub fn arrive(&mut self, text: &mut String) -> bool {
        let Some(run) = self.running.as_mut() else { return false };
        let Some((rx, since)) = self.stream.as_ref() else { return false };
        let partial = {
            let now = rx.borrow();
            if now.seq <= *since || now.task != AiTask::Compose || now.text.trim().is_empty() {
                return false;
            }
            now.text.clone()
        };
        if *text != run.shown {
            self.edited();
            return false;
        }
        let (next, _) = splice(&run.before, run.target, &partial);
        if next == *text {
            return false;
        }
        text.clone_from(&next);
        run.shown = next;
        true
    }

    /// The user edited the mail while the answer was arriving: stop, keep their text.
    fn edited(&mut self) {
        self.queued = None;
        self.stream = None;
        if let Some(task) = self.running.take().and_then(|run| run.task) {
            task.abort();
        }
        self.note = Some((EDITED.to_owned(), false));
    }

    /// The answer of `request` arrived (`Ok`: the text the engine returned), with the text
    /// written now being `text`. Returns the text to put in the mail.
    pub fn settle(&mut self, request: u64, text: &str, outcome: Result<String, String>) -> Option<String> {
        let run = self.running.take_if(|run| run.request == request)?;
        self.stream = None;
        // Ready for the next request.
        self.focus = self.open;
        if text != run.shown {
            self.note = Some((EDITED.to_owned(), false));
            return None;
        }
        match outcome {
            Ok(answer) => {
                let (after, at) = splice(&run.before, run.target, &answer);
                self.changes.push(Change {
                    before: run.before,
                    after: after.clone(),
                    at,
                    ask: run.ask,
                    target: run.target,
                });
                Some(after)
            }
            Err(error) => {
                self.note = Some((error, true));
                (run.shown != run.before).then_some(run.before)
            }
        }
    }

    /// "Hoàn tác": the text before the last answer, while the text is still that answer.
    pub fn undo(&mut self, text: &mut String) -> bool {
        if self.busy() || self.changes.last().is_none_or(|c| c.after != *text) {
            return false;
        }
        let Some(change) = self.changes.pop() else { return false };
        *text = change.before;
        self.note = None;
        true
    }

    /// "Thử lại": takes the last answer back and asks the same request again.
    pub fn retry(&mut self, text: &mut String, env: &AssistEnv) -> bool {
        if self.busy() || self.changes.last().is_none_or(|c| c.after != *text) {
            return false;
        }
        let Some(change) = self.changes.pop() else { return false };
        *text = change.before;
        self.launch(&change.ask, text, change.target, env);
        true
    }

    /// "Giữ": the answers stay and the box closes.
    pub fn keep(&mut self) {
        self.open = false;
        self.input.clear();
        self.changes.clear();
        self.note = None;
    }

    /// The box over the compose toolbar. Returns `true` when the user's action changed `text`
    /// (undo, retry); arriving answers change it too, without counting as an edit.
    pub fn ui(
        &mut self,
        ui: &mut egui::Ui,
        text: &mut String,
        selection: Option<(usize, usize)>,
        env: &AssistEnv,
    ) -> bool {
        if !self.open {
            return false;
        }
        self.arrive(text);
        if self.running.is_some() {
            ui.ctx().request_repaint_after(Duration::from_millis(50));
        }
        let p = Palette::get(ui);
        let mut changed = false;
        let mut close = false;
        egui::Frame::new()
            .fill(p.card)
            .stroke(egui::Stroke::new(1.0, p.brand))
            .corner_radius(theme::radius(theme::R_SM))
            .inner_margin(egui::Margin::symmetric(10, 6))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    icons::show(ui, Icon::Sparkles, 16.0, p.brand);
                    ui.label(theme::bold(TITLE, theme::SIZE_BODY).color(p.heading));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        close = widgets::icon_button(ui, Icon::Close, "Đóng (Esc)", 24.0).clicked();
                    });
                });
                if self.provider.is_none() {
                    ui.label(RichText::new(NO_PROVIDER).small());
                    return;
                }
                let busy = self.busy();
                let id = egui::Id::unique(("compose-ai", env.draft));
                let edit = ui.add_enabled(
                    !busy,
                    egui::TextEdit::singleline(&mut self.input).id(id).hint_text(HINT).desired_width(f32::INFINITY),
                );
                if std::mem::take(&mut self.focus) {
                    edit.request_focus();
                }
                let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                close |= edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Escape));
                let shown = target(text, selection, self.last_answer(text));
                if shown.mode == AiComposeMode::Selection {
                    ui.label(RichText::new(SELECTION).small().weak());
                }
                if self.running.is_some() {
                    let mut stop = false;
                    ui.horizontal_wrapped(|ui| {
                        ui.spinner();
                        ui.label("AI đang viết…");
                        stop = ui.small_button("Dừng").clicked();
                    });
                    if stop {
                        self.stop(text);
                    }
                } else if self.last_answer(text).is_some() {
                    ui.label(RichText::new(NEXT).small());
                    ui.horizontal(|ui| {
                        if widgets::button(ui, Kind::Primary, None, "Giữ", 26.0).clicked() {
                            self.keep();
                        }
                        if widgets::button(ui, Kind::Secondary, None, "Thử lại", 26.0).clicked() {
                            changed |= self.retry(text, env);
                        }
                        if widgets::button(ui, Kind::Secondary, None, "Hoàn tác", 26.0).clicked() {
                            changed |= self.undo(text);
                        }
                    });
                }
                if let Some((note, error)) = &self.note {
                    let tone = if *error { Tone::Bad } else { Tone::Info };
                    widgets::banner(ui, tone, Some(if *error { Icon::Alert } else { Icon::Info }), |ui| {
                        ui.label(RichText::new(note).small());
                    });
                }
                if enter && !busy {
                    let ask = std::mem::take(&mut self.input);
                    self.send(&ask, text, selection, env);
                    if !self.busy() {
                        // Refused (the note says why): the request stays to be fixed.
                        self.input = ask;
                    }
                    self.focus = true;
                }
            });
        if close {
            self.close(text);
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use vietmail_core_types::AiProviderKind;

    use super::*;

    fn env() -> AssistEnv {
        AssistEnv { account: AccountId::new(), draft: DraftId::new(), encrypted: false, replying: true }
    }

    fn deepseek() -> ActiveProvider {
        ActiveProvider { kind: AiProviderKind::DeepSeek, model: "deepseek-chat".into() }
    }

    fn ready() -> ComposeAssist {
        let mut assist = ComposeAssist::default();
        assist.offer(Some(&deepseek()), &mut String::new());
        assist.open();
        assist
    }

    #[test]
    fn an_empty_draft_is_written_the_selection_or_the_new_text_revised() {
        assert_eq!(target("", None, None), Target { mode: AiComposeMode::Write, range: (0, 0) });
        assert_eq!(target(" \n", Some((0, 1)), None).mode, AiComposeMode::Write);
        let text = "Chào anh,\nem gui bao cao\nCảm ơn anh.";
        assert_eq!(target(text, None, None), Target { mode: AiComposeMode::Revise, range: (0, 36) });
        assert_eq!(target(text, Some((4, 4)), None).mode, AiComposeMode::Revise, "a caret is no selection");
        assert_eq!(target(text, Some((10, 24)), None), Target { mode: AiComposeMode::Selection, range: (10, 24) });
        assert_eq!(target(text, Some((0, 36)), None).mode, AiComposeMode::Revise, "all of it is a revision");
        assert_eq!(target(text, Some((10, 99)), None).mode, AiComposeMode::Revise, "a stale selection is ignored");
        // A follow-up changes the last answer, unless the user picked something since.
        assert_eq!(target(text, None, Some((10, 24))).range, (10, 24));
        assert_eq!(target(text, Some((0, 9)), Some((10, 24))).range, (0, 9));
    }

    #[test]
    fn a_selection_is_replaced_in_place_with_its_spaces_kept() {
        let text = "Chào anh,\nem gui bao cao\nCảm ơn anh.";
        let selection = Target { mode: AiComposeMode::Selection, range: (10, 25) };
        assert_eq!(chars(text, selection.range), "em gui bao cao\n");
        let (after, at) = splice(text, selection, "  Em xin gửi anh báo cáo ạ.\n");
        assert_eq!(after, "Chào anh,\nEm xin gửi anh báo cáo ạ.\nCảm ơn anh.");
        assert_eq!(chars(&after, at), "Em xin gửi anh báo cáo ạ.");
        let (whole, at) = splice(text, Target { mode: AiComposeMode::Revise, range: (0, 36) }, "\nMới.\n");
        assert_eq!((whole.as_str(), at), ("Mới.", (0, 4)));
    }

    #[test]
    fn enter_sends_only_the_request_and_the_part_it_changes_never_the_mail() {
        let env = env();
        let mut a = ready();
        let text = "Chào anh,\nem gui bao cao\nCảm ơn anh.".to_owned();
        a.send("viết lịch sự hơn", &text, Some((10, 24)), &env);
        let job = a.take_job().unwrap();
        assert_eq!(job.selection.as_deref(), Some("em gui bao cao"));
        let Command::ComposeWithAi { request, selection, draft, .. } = job.command() else { panic!() };
        assert_eq!(
            (request.as_str(), selection, draft),
            ("viết lịch sự hơn", Some("em gui bao cao".into()), env.draft)
        );
        assert!(a.busy() && a.take_job().is_none(), "run once");

        // An encrypted mail, a request too long, or no provider: nothing is asked.
        let mut b = ready();
        b.send("ngắn hơn", &text, None, &AssistEnv { encrypted: true, ..env });
        b.send(&"a".repeat(MAX_AI_REQUEST_CHARS + 1), &text, None, &env);
        assert!(b.take_job().is_none() && b.note.as_ref().is_some_and(|(_, error)| *error));
        let mut none = ComposeAssist::default();
        none.send("ngắn hơn", &text, None, &env);
        assert!(none.take_job().is_none() && !none.offered());
    }

    #[test]
    fn answers_go_into_the_mail_each_one_undoable_and_a_follow_up_revises_the_last_one() {
        let env = env();
        let mut a = ready();
        let mut text = String::new();
        a.send("trả lời đồng ý", &text, None, &env);
        let first = a.take_job().unwrap();
        assert_eq!(first.selection, None, "an empty draft is written whole");
        text = a.settle(first.request, &text, Ok("Dạ em đồng ý ạ.\n".into())).unwrap();
        assert_eq!(text, "Dạ em đồng ý ạ.");

        // The user adds a line of their own, then asks to revise only the answer.
        text = format!("{text}\nEm cảm ơn anh.");
        a.send("trang trọng hơn", &text, None, &env);
        let second = a.take_job().unwrap();
        assert_eq!(second.selection, None, "edited since: the whole new text is revised");
        text = a.settle(second.request, &text, Ok("Kính gửi anh, em xin xác nhận tham dự.".into())).unwrap();
        a.send("ngắn hơn", &text, None, &env);
        let third = a.take_job().unwrap();
        assert_eq!(third.selection, None, "the last answer is all of the text");

        // Selected part, then a follow-up revises that answer only.
        let mut b = ready();
        let mut text = "Chào anh,\nem gui bao cao\nCảm ơn anh.".to_owned();
        b.send("có dấu", &text, Some((10, 24)), &env);
        let job = b.take_job().unwrap();
        text = b.settle(job.request, &text, Ok("Em gửi báo cáo".into())).unwrap();
        b.send("thêm ạ", &text, None, &env);
        let follow = b.take_job().unwrap();
        assert_eq!(follow.selection.as_deref(), Some("Em gửi báo cáo"));
        text = b.settle(follow.request, &text, Ok("Em gửi báo cáo ạ".into())).unwrap();
        assert_eq!(text, "Chào anh,\nEm gửi báo cáo ạ\nCảm ơn anh.");

        // Each answer is one undo step.
        assert!(b.undo(&mut text));
        assert_eq!(text, "Chào anh,\nEm gửi báo cáo\nCảm ơn anh.");
        assert!(b.undo(&mut text));
        assert_eq!(text, "Chào anh,\nem gui bao cao\nCảm ơn anh.");
        assert!(!b.undo(&mut text));
    }

    #[test]
    fn retry_asks_the_same_request_on_the_same_text_and_edits_are_never_overwritten() {
        let env = env();
        let mut a = ready();
        let mut text = "Chào anh,\nem gui bao cao".to_owned();
        a.send("có dấu", &text, Some((10, 24)), &env);
        let job = a.take_job().unwrap();
        text = a.settle(job.request, &text, Ok("Em gửi báo cáo".into())).unwrap();
        assert!(a.retry(&mut text, &env));
        assert_eq!(text, "Chào anh,\nem gui bao cao", "the answer is taken back first");
        let again = a.take_job().unwrap();
        assert_eq!((again.ask.as_str(), again.selection.as_deref()), ("có dấu", Some("em gui bao cao")));

        // The user typed while it was being answered: their text stays.
        text.push_str(" nhé");
        assert_eq!(a.settle(again.request, &text, Ok("Em gửi báo cáo".into())), None);
        assert_eq!(a.note.as_ref().map(|(n, _)| n.as_str()), Some(EDITED));
        // A late or failed answer of another request changes nothing.
        assert_eq!(a.settle(again.request, &text, Ok("x".into())), None);
    }

    #[test]
    fn claude_code_writes_into_the_mail_as_it_arrives_and_stopping_puts_the_text_back() {
        let env = env();
        let (tx, rx) = watch::channel(AiStream::default());
        let mut a = ready();
        let mut text = "Chào anh,\nem gui bao cao".to_owned();
        a.send("có dấu", &text, Some((10, 24)), &env);
        let job = a.take_job().unwrap();
        a.follow(rx);
        tx.send_modify(|s| {
            s.seq += 1;
            s.task = AiTask::Summarize;
            s.text = "khác".into();
        });
        assert!(!a.arrive(&mut text), "another task's answer is not this one");
        tx.send_modify(|s| {
            s.seq += 1;
            s.task = AiTask::Compose;
            s.text = "Em gửi".into();
        });
        assert!(a.arrive(&mut text));
        assert_eq!(text, "Chào anh,\nEm gửi");
        a.stop(&mut text);
        assert_eq!(text, "Chào anh,\nem gui bao cao", "stopped: the text is back");
        assert_eq!(a.settle(job.request, &text, Ok("Em gửi báo cáo".into())), None);

        // Typing while it arrives stops it and keeps what the user has.
        let (tx, rx) = watch::channel(AiStream::default());
        a.send("có dấu", &text, Some((10, 24)), &env);
        let _job = a.take_job().unwrap();
        a.follow(rx);
        tx.send_modify(|s| {
            s.seq += 1;
            s.task = AiTask::Compose;
            s.text = "Em".into();
        });
        assert!(a.arrive(&mut text));
        text.push('!');
        tx.send_modify(|s| s.text = "Em gửi báo".into());
        assert!(!a.arrive(&mut text));
        assert_eq!((text.as_str(), a.busy()), ("Chào anh,\nEm!", false));

        // A failure after part of the answer arrived puts the text back.
        let (tx, rx) = watch::channel(AiStream::default());
        let mut text = "Chào anh,\nem gui bao cao".to_owned();
        a.send("có dấu", &text, Some((10, 24)), &env);
        let job = a.take_job().unwrap();
        a.follow(rx);
        tx.send_modify(|s| {
            s.seq += 1;
            s.task = AiTask::Compose;
            s.text = "Em".into();
        });
        a.arrive(&mut text);
        let back = a.settle(job.request, &text, Err("lỗi".into()));
        assert_eq!(back.as_deref(), Some("Chào anh,\nem gui bao cao"));
    }

    #[test]
    fn a_new_provider_stops_the_request_and_closing_forgets_the_conversation() {
        let env = env();
        let mut a = ready();
        let mut text = "Chào anh".to_owned();
        a.send("ngắn hơn", &text, None, &env);
        let job = a.take_job().unwrap();
        a.offer(None, &mut text);
        assert!(!a.busy() && !a.offered());
        assert_eq!(a.settle(job.request, &text, Ok("x".into())), None);

        let mut b = ready();
        b.send("ngắn hơn", &text, None, &env);
        let job = b.take_job().unwrap();
        text = b.settle(job.request, &text, Ok("Chào".into())).unwrap();
        b.close(&mut text);
        assert_eq!(text, "Chào", "the answer stays in the mail");
        assert!(!b.is_open() && !b.undo(&mut text), "the conversation ends with the box");
    }
}
