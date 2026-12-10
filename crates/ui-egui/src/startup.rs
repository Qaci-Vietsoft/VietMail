//! The window's first moments: it opens at once with "Đang mở hộp thư…" while the host opens
//! the store, starts the engine, connects the accounts and (when launched by V-Launcher)
//! exchanges the launch code, all on another thread. The mailbox replaces this screen as soon
//! as the host is ready; a host that cannot open is explained here instead of on a console the
//! user never sees.

use std::path::PathBuf;
use std::sync::{Arc, mpsc};
use std::time::Duration;

use eframe::egui::{self, RichText};
use vietmail_core_types::ErrorCode;
use vietmail_host::Host;

use crate::app::DesktopApp;
use crate::icons::{self, Icon};
use crate::prefs::Prefs;
use crate::theme::{self, Palette, Tone};
use crate::veco::VecoState;
use crate::{texts, widgets};

enum Stage {
    Opening(mpsc::Receiver<Result<Host, ErrorCode>>),
    Ready(Box<DesktopApp>),
    Failed(String),
}

/// The desktop window until (and after) the host is ready.
pub struct Startup {
    runtime: Arc<tokio::runtime::Runtime>,
    data_dir: PathBuf,
    notes: Vec<String>,
    veco: VecoState,
    stage: Stage,
}

impl Startup {
    /// Installs the theme and starts `open` (the blocking `Host::open`) on its own thread.
    /// `veco` is the launch state ([`VecoState::at_launch`]) shown while waiting.
    #[must_use]
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        runtime: Arc<tokio::runtime::Runtime>,
        data_dir: PathBuf,
        notes: Vec<String>,
        veco: VecoState,
        open: impl FnOnce() -> Result<Host, ErrorCode> + Send + 'static,
    ) -> Self {
        theme::install(&cc.egui_ctx, Prefs::load(&data_dir).dark());
        let (tx, rx) = mpsc::channel();
        let ctx = cc.egui_ctx.clone();
        let spawned = std::thread::Builder::new().name("vietmail-open".into()).spawn(move || {
            // The window is gone when the send fails: nothing left to tell.
            let _ = tx.send(open());
            ctx.request_repaint();
        });
        let stage = match spawned {
            Ok(_) => Stage::Opening(rx),
            Err(e) => Stage::Failed(format!("Không khởi động được VietMail: {e}")),
        };
        Self { runtime, data_dir, notes, veco, stage }
    }

    /// Moves on once the host answered.
    fn poll(&mut self, ctx: &egui::Context) {
        let Stage::Opening(rx) = &self.stage else { return };
        let next = match rx.try_recv() {
            Ok(Ok(host)) => {
                let veco = VecoState::resolve(host.feco_session().map(|s| s.map(|s| &s.identity)));
                let mut notes = std::mem::take(&mut self.notes);
                for (account, e) in host.attach_errors() {
                    notes.push(format!("Tài khoản {account} chưa kết nối được: {}", texts::error(e)));
                }
                if let VecoState::Failed(_) = &veco {
                    notes.push("Không kết nối được V-Eco — đang chạy độc lập.".to_owned());
                }
                let app =
                    DesktopApp::new(ctx, Arc::clone(&self.runtime), Arc::new(host), self.data_dir.clone(), notes, veco);
                Stage::Ready(Box::new(app))
            }
            Ok(Err(e)) => Stage::Failed(texts::error(&e)),
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => Stage::Failed("Không mở được dữ liệu VietMail.".to_owned()),
        };
        self.stage = next;
    }

    /// The centred card shown while opening or after a failure.
    fn splash(&self, ui: &mut egui::Ui) {
        let p = Palette::get(ui);
        egui::CentralPanel::default().frame(egui::Frame::new().fill(p.bg)).show(ui, |ui| {
            let width = (ui.available_width() - 48.0).clamp(260.0, 440.0);
            ui.add_space((ui.available_height() * 0.3).max(24.0));
            ui.vertical_centered(|ui| {
                ui.set_max_width(width);
                widgets::card(ui, |ui| {
                    ui.horizontal(|ui| {
                        let (rect, _) = ui.allocate_exact_size(egui::Vec2::splat(28.0), egui::Sense::hover());
                        icons::logo(ui.painter(), rect);
                        ui.label(theme::bold("VietMail", 18.0).color(p.heading));
                    });
                    ui.add_space(10.0);
                    match &self.stage {
                        Stage::Failed(reason) => {
                            widgets::banner(ui, Tone::Bad, Some(Icon::Alert), |ui| {
                                ui.label(theme::bold("Không mở được hộp thư", theme::SIZE_BODY));
                                ui.label(reason);
                            });
                            ui.add_space(8.0);
                            if widgets::button(ui, widgets::Kind::Secondary, Some(Icon::Close), "Đóng VietMail", 32.0)
                                .clicked()
                            {
                                ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                            }
                        }
                        _ => {
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.label(RichText::new("Đang mở hộp thư…").color(p.fg));
                            });
                            if self.veco == VecoState::Connecting {
                                ui.add_space(4.0);
                                ui.label(
                                    RichText::new("Đang đăng nhập V-Eco bằng phiên V-Launcher…")
                                        .size(theme::SIZE_SMALL)
                                        .color(p.muted_fg),
                                );
                            }
                        }
                    }
                });
            });
        });
    }
}

impl eframe::App for Startup {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        self.poll(&ui.ctx().clone());
        if let Stage::Ready(app) = &mut self.stage {
            app.ui(ui, frame);
            return;
        }
        self.splash(ui);
        if matches!(self.stage, Stage::Opening(_)) {
            // The opener wakes the window; this only keeps the spinner turning.
            ui.ctx().request_repaint_after(Duration::from_millis(100));
        }
    }
}
