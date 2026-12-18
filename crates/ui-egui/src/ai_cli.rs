//! Cài đặt › Trợ lý AI › "AI CLI đã đăng nhập trên máy": which of Codex CLI, Claude Code and
//! Gemini CLI are installed and signed in, "Thiết lập tự động" (the first one signed in),
//! the commands to install or sign in when one is missing (shown and copied, never run), and
//! "Kiểm tra", which asks the selected tool a fixed one-word question when clicked.
//!
//! The panel runs its own host jobs through an [`EngineLink`] given by the app when the settings
//! window opens. "Dừng" aborts the job, which ends the tool with its whole process tree. Claude
//! Code's answer shows word by word, and while Claude Code is selected the app keeps one Claude
//! Code process waiting for the question ([`CliPanel::warm_target`]).

use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant};

use eframe::egui::{self, RichText};
use tokio::task::AbortHandle;
use vietmail_core_types::{AccountId, AiCliTool, AiProviderConfig, ErrorCode};
use vietmail_host::ai_cli::{self, AiCliAnswer, AiCliError, SignIn, ToolStatus};

use crate::ai::AiIntent;
use crate::bridge::EngineLink;
use crate::icons::Icon;
use crate::texts::ai_cli as t;
use crate::theme::{self, Palette, Tone};
use crate::widgets::{self, Kind};

type Asked = Result<AiCliAnswer, AiCliError>;

/// A question running.
struct Running {
    tool: AiCliTool,
    since: Instant,
    rx: Receiver<Result<Asked, ErrorCode>>,
    task: AbortHandle,
}

/// What the last question gave.
#[derive(Debug, Clone, PartialEq)]
enum TestResult {
    Answer { tool: AiCliTool, answer: AiCliAnswer },
    Error(String),
    Stopped,
}

/// The command-line tool part of Cài đặt › Trợ lý AI for one account.
#[derive(Default)]
pub struct CliPanel {
    link: Option<EngineLink>,
    account: Option<AccountId>,
    /// `None` until the first check answered.
    statuses: Option<Vec<ToolStatus>>,
    checking: Option<Receiver<Result<Vec<ToolStatus>, ErrorCode>>>,
    selected: Option<AiCliTool>,
    model: String,
    note: Option<(String, bool)>,
    running: Option<Running>,
    result: Option<TestResult>,
}

impl CliPanel {
    /// The app's engine link for `account` (the settings window just opened). The tools are
    /// checked only once the AI tab is shown: no process starts before.
    pub fn connect(&mut self, account: AccountId, link: EngineLink) {
        self.account = Some(account);
        self.link = Some(link);
    }

    /// The account uses `tool` with `model` (from the engine).
    pub fn chosen(&mut self, tool: AiCliTool, model: &str) {
        if self.running.is_none() {
            self.selected = Some(tool);
            model.clone_into(&mut self.model);
        }
    }

    /// Looks again at which tools are installed and signed in.
    pub fn check(&mut self) {
        let Some(link) = &self.link else { return };
        self.note = None;
        self.checking = Some(link.spawn(|host| async move { Ok(host.ai_cli_status().await) }));
    }

    /// Stops the question running, with the tool's process tree (the window closes too).
    pub fn stop(&mut self) {
        if let Some(running) = self.running.take() {
            running.task.abort();
            self.result = Some(TestResult::Stopped);
        }
    }

    fn poll(&mut self) {
        if let Some(rx) = &self.checking {
            match rx.try_recv() {
                Ok(Ok(statuses)) => {
                    // Nothing is picked for the user: a tool is selected only by a click, or
                    // because the account already uses it.
                    self.statuses = Some(statuses);
                    self.checking = None;
                }
                Ok(Err(_)) | Err(TryRecvError::Disconnected) => {
                    self.statuses = Some(Vec::new());
                    self.checking = None;
                    self.note = Some((t::CHECK_FAILED.to_owned(), true));
                }
                Err(TryRecvError::Empty) => {}
            }
        }
        if let Some(running) = &self.running {
            let tool = running.tool;
            let reply = match running.rx.try_recv() {
                Ok(reply) => reply,
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => Err(ErrorCode::NetworkUnavailable),
            };
            self.running = None;
            self.result = Some(match reply {
                Ok(Ok(answer)) => {
                    if matches!(answer.saved, Some(Ok(()))) && self.selected == Some(tool) {
                        self.model.clone_from(&answer.model);
                    }
                    TestResult::Answer { tool, answer }
                }
                Ok(Err(e)) => TestResult::Error(t::error(tool, &e)),
                Err(e) => TestResult::Error(crate::texts::error(&e)),
            });
        }
    }

    /// The model a Claude Code process should wait with for "Kiểm tra" (Claude Code selected and
    /// installed, no question running), if any.
    #[must_use]
    pub fn warm_target(&self) -> Option<String> {
        let installed = self.statuses.as_ref()?.iter().any(|s| s.tool == AiCliTool::Claude && s.usable());
        (installed && self.selected == Some(AiCliTool::Claude) && self.running.is_none())
            .then(|| self.model.trim().to_owned())
    }

    /// Draws the panel. Choosing a tool keeps the key or link side as it is, unused.
    pub fn ui(&mut self, ui: &mut egui::Ui) -> Option<AiIntent> {
        if self.statuses.is_none() && self.checking.is_none() {
            self.check();
        }
        self.poll();
        if self.checking.is_some() || self.running.is_some() {
            ui.ctx().request_repaint_after(Duration::from_millis(500));
        }
        let mut intent = None;
        ui.horizontal(|ui| {
            ui.label(theme::bold(t::TOOLS_TITLE, theme::SIZE_BODY));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if self.checking.is_none()
                    && self.link.is_some()
                    && widgets::button(ui, Kind::Secondary, Some(Icon::Refresh), t::CHECK_AGAIN, 28.0).clicked()
                {
                    self.check();
                }
            });
        });
        ui.add_space(4.0);
        let statuses = self.statuses.clone();
        match &statuses {
            None => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(t::CHECKING);
                });
            }
            Some(list) => self.tool_rows(ui, list),
        }
        ui.add_space(12.0);
        let ready = statuses.is_some() && self.running.is_none();
        let mut asked = None;
        ui.horizontal_wrapped(|ui| {
            ui.add_enabled_ui(ready, |ui| {
                if widgets::button(ui, Kind::Primary, Some(Icon::Check), t::USE_SELECTED, 32.0).clicked() {
                    asked = Some(false);
                }
                if widgets::button(ui, Kind::Secondary, Some(Icon::Bolt), t::AUTO, 32.0).clicked() {
                    asked = Some(true);
                }
            });
        });
        if let Some(auto) = asked {
            intent = self.choose(auto, statuses.as_deref().unwrap_or_default());
        }
        if let Some((text, bad)) = &self.note {
            let tone = if *bad { Tone::Bad } else { Tone::Ok };
            ui.label(RichText::new(text).color(Palette::get(ui).tone(tone).1));
        }
        ui.add_space(14.0);
        self.test_block(ui);
        intent
    }

    /// One row per tool in a bordered list: the choice, whose account it uses, its state as a
    /// pill, one line on what it is good for, and the command to install or sign in when one is
    /// needed. Picking one only changes the choice; nothing is saved before a button.
    fn tool_rows(&mut self, ui: &mut egui::Ui, list: &[ToolStatus]) {
        let p = Palette::get(ui);
        let mut selected = self.selected;
        egui::Frame::new()
            .stroke(egui::Stroke::new(1.0, p.border))
            .corner_radius(theme::radius(theme::R_SM))
            .inner_margin(egui::Margin::symmetric(12, 8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                for (i, status) in list.iter().enumerate() {
                    if i > 0 {
                        ui.separator();
                    }
                    let installed = status.program.is_some();
                    let (pill, more) = t::short_status(status);
                    let tone = if !installed {
                        Tone::Info
                    } else if status.outdated {
                        Tone::Bad
                    } else if status.sign_in == SignIn::SignedIn {
                        Tone::Ok
                    } else {
                        Tone::Wait
                    };
                    ui.horizontal(|ui| {
                        ui.add_enabled_ui(installed, |ui| {
                            ui.radio_value(
                                &mut selected,
                                Some(status.tool),
                                theme::bold(status.tool.label(), theme::SIZE_BODY),
                            )
                        });
                        ui.label(RichText::new(format!("· tài khoản {}", t::vendor(status.tool))).color(p.muted_fg));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            widgets::pill(ui, None, pill, tone);
                        });
                    });
                    ui.horizontal_wrapped(|ui| {
                        ui.add_space(26.0);
                        ui.label(RichText::new(t::tool_hint(status.tool)).size(theme::SIZE_SMALL).color(p.muted_fg));
                    });
                    if let Some(more) = more {
                        ui.horizontal_wrapped(|ui| {
                            ui.add_space(26.0);
                            ui.label(RichText::new(more).size(theme::SIZE_SMALL));
                        });
                    }
                    if !installed || status.outdated {
                        command_line(ui, if installed { "Cập nhật:" } else { "Cài:" }, status.tool.install_command());
                    } else if status.sign_in == SignIn::SignedOut {
                        if status.tool == AiCliTool::Gemini {
                            ui.horizontal_wrapped(|ui| {
                                ui.add_space(26.0);
                                ui.label(RichText::new(t::login_hint(status.tool)).size(theme::SIZE_SMALL));
                            });
                        } else {
                            command_line(ui, "Đăng nhập:", status.tool.login_command());
                        }
                    }
                }
            });
        if selected != self.selected && self.running.is_none() {
            self.selected = selected;
            self.result = None;
        }
    }

    /// "Thiết lập tự động" (`auto`) or "Dùng công cụ đã chọn": the provider to save.
    fn choose(&mut self, auto: bool, statuses: &[ToolStatus]) -> Option<AiIntent> {
        self.note = None;
        let tool = if auto {
            let Some(tool) = ai_cli::auto_choice(statuses) else {
                self.note = Some((t::AUTO_NONE.to_owned(), true));
                return None;
            };
            self.selected = Some(tool);
            tool
        } else {
            let Some(status) =
                self.selected.and_then(|tool| statuses.iter().find(|s| s.tool == tool && s.program.is_some()))
            else {
                self.note = Some((t::NOTHING_SELECTED.to_owned(), true));
                return None;
            };
            if status.outdated {
                self.note = Some((t::error(status.tool, &AiCliError::Outdated { detail: String::new() }), true));
                return None;
            }
            status.tool
        };
        let model = self.model.trim();
        let config = AiProviderConfig::new(tool.kind(), model);
        if config.validate().is_err() {
            self.note = Some((crate::texts::ai::MODEL_INVALID.to_owned(), true));
            return None;
        }
        Some(AiIntent::UseCli { config })
    }

    /// "Kiểm tra": one button that asks the selected tool a fixed one-word question, to show
    /// that it answers on this machine; the result is one line.
    fn test_block(&mut self, ui: &mut egui::Ui) {
        let Some(tool) = self.selected else { return };
        let p = Palette::get(ui);
        ui.horizontal_wrapped(|ui| {
            if let Some(running) = &self.running {
                ui.spinner();
                ui.label(format!("Đang kiểm tra {}… ({} giây)", running.tool.label(), running.since.elapsed().as_secs()));
                if widgets::button(ui, Kind::Secondary, Some(Icon::Close), t::TEST_STOP, 28.0).clicked() {
                    self.stop();
                }
                return;
            }
            if widgets::button(ui, Kind::Secondary, Some(Icon::Bolt), t::TEST_SEND, 30.0)
                .on_hover_text(t::test_scope(tool))
                .clicked()
            {
                self.send(tool);
            }
            match &self.result {
                Some(TestResult::Answer { tool, answer }) => {
                    ui.label(
                        RichText::new(t::test_ok(*tool, answer.elapsed.as_secs_f32())).color(p.tone(Tone::Ok).1),
                    );
                }
                Some(TestResult::Stopped) => {
                    ui.label(RichText::new(t::TEST_STOPPED).weak());
                }
                Some(TestResult::Error(_)) | None => {}
            }
        });
        if let Some(TestResult::Error(text)) = &self.result {
            widgets::banner(ui, Tone::Bad, Some(Icon::Alert), |ui| ui.label(text));
        }
    }

    fn send(&mut self, tool: AiCliTool) {
        let (Some(link), Some(account)) = (&self.link, self.account) else { return };
        let question = t::TEST_DEFAULT.to_owned();
        let model = self.model.trim().to_owned();
        let (rx, task) = link
            .spawn_abortable(move |host| async move { Ok(host.ask_ai_cli(account, tool, &model, &question).await) });
        self.result = None;
        self.running = Some(Running { tool, since: Instant::now(), rx, task });
    }
}

impl Drop for CliPanel {
    fn drop(&mut self) {
        // The settings window closed: a question still running is stopped with its tool.
        self.stop();
    }
}

/// A command for the user to run themselves, with a copy button.
fn command_line(ui: &mut egui::Ui, label: &str, command: &str) {
    ui.horizontal_wrapped(|ui| {
        ui.add_space(26.0);
        ui.label(RichText::new(label).small());
        ui.label(RichText::new(command).small().monospace());
        if ui.small_button(t::COPY).on_hover_text(t::COPIED).clicked() {
            ui.ctx().copy_text(command.to_owned());
        }
    });
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use vietmail_core_types::AiProviderKind;

    use super::*;

    fn status(tool: AiCliTool, sign_in: SignIn) -> ToolStatus {
        ToolStatus { tool, program: Some(PathBuf::from("x")), sign_in, version: None, outdated: false }
    }

    #[test]
    fn auto_set_up_saves_the_first_signed_in_tool_without_any_key() {
        let mut panel = CliPanel::default();
        let list = [status(AiCliTool::Codex, SignIn::SignedOut), status(AiCliTool::Claude, SignIn::SignedIn)];
        let intent = panel.choose(true, &list);
        assert_eq!(intent, Some(AiIntent::UseCli { config: AiProviderConfig::new(AiProviderKind::ClaudeCli, "") }));
        assert_eq!(panel.selected, Some(AiCliTool::Claude));

        let none = [status(AiCliTool::Gemini, SignIn::Unknown)];
        assert_eq!(panel.choose(true, &none), None);
        assert_eq!(panel.note.as_ref().map(|n| n.0.as_str()), Some(t::AUTO_NONE));
    }

    #[test]
    fn a_tool_is_chosen_in_one_click_and_bad_models_are_refused() {
        let mut panel = CliPanel::default();
        let list = [status(AiCliTool::Codex, SignIn::SignedIn)];
        // The key side is kept by the engine: nothing to confirm a second time.
        assert!(matches!(panel.choose(true, &list), Some(AiIntent::UseCli { .. })));

        panel.model = "--yolo".into();
        assert_eq!(panel.choose(false, &list), None);
        panel.model = "gpt-6.1-terra".into();
        panel.selected = Some(AiCliTool::Gemini);
        assert_eq!(panel.choose(false, &list), None, "Gemini is not installed here");
        panel.selected = Some(AiCliTool::Codex);
        assert_eq!(
            panel.choose(false, &list),
            Some(AiIntent::UseCli { config: AiProviderConfig::new(AiProviderKind::CodexCli, "gpt-6.1-terra") })
        );
        let old_gemini = [ToolStatus {
            outdated: true,
            version: Some("0.1.7".into()),
            ..status(AiCliTool::Gemini, SignIn::SignedIn)
        }];
        panel.selected = Some(AiCliTool::Gemini);
        assert_eq!(panel.choose(false, &old_gemini), None, "an outdated Gemini CLI is never chosen");
        assert!(panel.note.as_ref().is_some_and(|n| n.0.contains("npm install -g @google/gemini-cli")));
        assert_eq!(panel.choose(true, &old_gemini), None);
    }

    #[test]
    fn a_claude_code_process_waits_only_while_claude_code_is_selected_and_usable() {
        let mut panel = CliPanel::default();
        assert_eq!(panel.warm_target(), None, "not checked yet");
        panel.statuses =
            Some(vec![status(AiCliTool::Claude, SignIn::SignedIn), status(AiCliTool::Codex, SignIn::SignedIn)]);
        panel.selected = Some(AiCliTool::Codex);
        assert_eq!(panel.warm_target(), None);
        panel.selected = Some(AiCliTool::Claude);
        panel.model = " haiku ".into();
        assert_eq!(panel.warm_target().as_deref(), Some("haiku"));
        panel.statuses = Some(vec![status(AiCliTool::Claude, SignIn::SignedOut)]);
        assert_eq!(panel.warm_target(), None, "signed out: nothing to wait for");
    }

    #[test]
    fn the_test_answer_shows_model_time_and_tokens_and_old_tools_say_so() {
        let answer = AiCliAnswer {
            text: "ok".into(),
            model: "haiku".into(),
            elapsed: Duration::from_millis(2500),
            first_token: Some(Duration::from_millis(1400)),
            warm: true,
            usage: ai_cli::Usage {
                input_tokens: Some(732),
                output_tokens: Some(4),
                cost_usd: Some(0.000_148),
                served_by: Some("claude-haiku-5-5".into()),
            },
            saved: None,
        };
        let line = t::answer_line(AiCliTool::Claude, &answer);
        for part in [
            "haiku (claude-haiku-5-5)",
            "chữ đầu tiên sau 1.4 giây",
            "tổng 2.5 giây",
            t::WARM,
            "732 token vào, 4 token ra",
            "0.00015 USD",
        ] {
            assert!(line.contains(part), "{line}");
        }
        let old =
            ToolStatus { outdated: true, version: Some("0.1.7".into()), ..status(AiCliTool::Gemini, SignIn::SignedIn) };
        assert!(t::status(&old).starts_with("Gemini CLI quá cũ (bản 0.1.7)"));
        assert!(t::speed_note(AiCliTool::Codex).contains("30 nghìn token"));
    }
}
