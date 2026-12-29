//! Cài đặt › Bảo mật: the account's own keys. S/MIME: pick a certificate already in the Windows
//! store (a USB token's included) instead of importing a `.pfx`. OpenPGP: pick the certificate
//! exported from Kleopatra; the engine finds its secret halves in `gpg-agent`.
//!
//! The panel runs its own engine jobs through an [`EngineLink`] given by the app when the
//! settings window opens; without one nothing is offered. Drawing is kept in [`OwnKeys::smime_ui`]
//! and [`OwnKeys::pgp_ui`] so a redesigned settings window can place them anywhere.

use std::sync::mpsc::{Receiver, TryRecvError};

use eframe::egui::{self, RichText};
use vietmail_core_types::{AccountId, ErrorCode};
use vietmail_engine::{Command, CommandResult, Query, QueryResult, SmimeCandidate};
use vietmail_ports::{CertMetadata, KeyHandle};

use crate::bridge::EngineLink;
use crate::texts;

/// What the engine said about the account's keys.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KeysView {
    pub smime: Option<CertMetadata>,
    pub pgp: Option<String>,
    pub candidates: Vec<SmimeCandidate>,
    /// Why the Windows store could not be read.
    pub store_error: Option<String>,
}

/// A job's answer.
#[derive(Debug)]
pub enum KeysReply {
    Listed(KeysView),
    /// A key was set: what to say.
    Set(String),
}

/// The own-keys part of Cài đặt › Bảo mật for one account.
#[derive(Default)]
pub struct OwnKeys {
    link: Option<EngineLink>,
    account: Option<AccountId>,
    pub view: Option<KeysView>,
    /// The certificate list is open.
    choosing: bool,
    pending: Option<Receiver<Result<KeysReply, ErrorCode>>>,
    /// What to tell the user (`true`: an error).
    pub note: Option<(String, bool)>,
}

/// Reads [`QueryResult::OwnKeys`].
#[must_use]
pub fn keys_view(result: QueryResult) -> Option<KeysView> {
    let QueryResult::OwnKeys { smime, pgp, candidates, store_error } = result else { return None };
    Some(KeysView { smime, pgp, candidates, store_error: store_error.as_ref().map(store_problem) })
}

/// Why the store could not be listed, for the user.
fn store_problem(e: &ErrorCode) -> String {
    match e {
        ErrorCode::CryptoIdentityMissing => texts::on_this_system("Máy này chưa có dịch vụ chứng thư của Windows cho VietMail."),
        other => texts::error(other),
    }
}

/// The name shown for a certificate: its subject and validity.
#[must_use]
pub fn certificate_label(m: &CertMetadata) -> String {
    format!("{} · hạn đến {}", m.subject, texts::date_time(m.not_after))
}

/// Whether `candidate` is the certificate in use.
#[must_use]
pub fn in_use(view: &KeysView, candidate: &SmimeCandidate) -> bool {
    view.smime.as_ref().is_some_and(|m| m.fingerprint_sha256 == candidate.metadata.fingerprint_sha256)
}

impl OwnKeys {
    /// The app's engine link for `account` (the settings window just opened): reads the keys.
    pub fn connect(&mut self, account: AccountId, link: EngineLink) {
        self.link = Some(link);
        self.account = Some(account);
        self.refresh();
    }

    /// Something can be done (the app gave an engine link).
    #[must_use]
    pub fn available(&self) -> bool {
        self.link.is_some()
    }

    #[must_use]
    pub fn busy(&self) -> bool {
        self.pending.is_some()
    }

    fn run<F, Fut>(&mut self, job: F)
    where
        F: FnOnce(std::sync::Arc<vietmail_host::Host>) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = Result<KeysReply, ErrorCode>> + Send + 'static,
    {
        if let Some(link) = &self.link {
            self.pending = Some(link.spawn(job));
        }
    }

    fn refresh(&mut self) {
        let Some(account) = self.account else { return };
        self.run(move |host| async move {
            let result = host.engine().query(Query::OwnKeys { account }).await?;
            keys_view(result).map(KeysReply::Listed).ok_or(ErrorCode::CryptoMalformed)
        });
    }

    /// Uses the store certificate `handle` for S/MIME.
    pub fn use_certificate(&mut self, handle: KeyHandle) {
        let Some(account) = self.account else { return };
        self.run(move |host| async move {
            let result = host.engine().execute(Command::SetSmimeIdentity { account, handle }).await?;
            let name = match result {
                CommandResult::Certificate { metadata } => metadata.subject,
                _ => String::new(),
            };
            Ok(KeysReply::Set(format!("Đã chọn chứng thư S/MIME: {name}")))
        });
        self.choosing = false;
    }

    /// Uses the OpenPGP certificate `certificate` (the user's own, exported from Kleopatra).
    pub fn use_pgp_certificate(&mut self, certificate: Vec<u8>) {
        let Some(account) = self.account else { return };
        self.run(move |host| async move {
            let result = host.engine().execute(Command::UseOwnPgpKey { account, certificate }).await?;
            let fingerprint = match result {
                CommandResult::Keys { fingerprints } => fingerprints.into_iter().next().unwrap_or_default(),
                _ => String::new(),
            };
            Ok(KeysReply::Set(format!("Đã đặt khóa OpenPGP của bạn: {fingerprint}")))
        });
    }

    /// Takes a finished job's answer (each frame).
    pub fn poll(&mut self) {
        let Some(rx) = &self.pending else { return };
        let reply = match rx.try_recv() {
            Ok(reply) => reply,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err(ErrorCode::NetworkUnavailable),
        };
        self.pending = None;
        self.settle(reply);
    }

    /// Applies a job's answer.
    pub fn settle(&mut self, reply: Result<KeysReply, ErrorCode>) {
        match reply {
            Ok(KeysReply::Listed(view)) => self.view = Some(view),
            Ok(KeysReply::Set(note)) => {
                self.note = Some((note, false));
                self.refresh();
            }
            Err(e) => self.note = Some((own_key_error(&e), true)),
        }
    }

    /// S/MIME: the certificate in use and the store's certificates to pick from.
    pub fn smime_ui(&mut self, ui: &mut egui::Ui) {
        if !self.available() {
            return;
        }
        self.poll();
        let Some(view) = self.view.clone() else {
            ui.spinner();
            return;
        };
        ui.add_space(4.0);
        match &view.smime {
            Some(m) => ui.label(format!("Đang dùng: {}", certificate_label(m))),
            None => ui.label(RichText::new("Chưa chọn chứng thư S/MIME cho tài khoản này.").weak()),
        };
        ui.add_enabled_ui(!self.busy(), |ui| {
            if ui.button(texts::on_this_system("Chọn chứng thư có sẵn trong Windows / USB Token…")).clicked() {
                self.choosing = !self.choosing;
                self.refresh();
            }
        });
        if !self.choosing {
            return;
        }
        if let Some(why) = &view.store_error {
            ui.label(RichText::new(why).weak());
        } else if view.candidates.is_empty() {
            ui.label(
                RichText::new(texts::on_this_system(
                    "Kho chứng thư cá nhân của Windows chưa có chứng thư kèm khóa riêng. Cắm USB Token (đã cài trình \
                     điều khiển của nhà cung cấp) hoặc nhập tệp .pfx, rồi bấm lại.",
                ))
                .weak(),
            );
        }
        let mut chosen = None;
        egui::Grid::new("smime-candidates").num_columns(2).spacing([8.0, 4.0]).show(ui, |ui| {
            for c in &view.candidates {
                ui.label(certificate_label(&c.metadata));
                if in_use(&view, c) {
                    ui.label(RichText::new("Đang dùng").weak());
                } else if c.email_protection {
                    if ui.add_enabled(!self.busy(), egui::Button::new("Dùng")).clicked() {
                        chosen = Some(c.handle.clone());
                    }
                } else {
                    ui.label(RichText::new("Không dùng cho thư").weak())
                        .on_hover_text("Chứng thư này không cho phép bảo vệ thư (Email Protection).");
                }
                ui.end_row();
            }
        });
        if let Some(handle) = chosen {
            self.use_certificate(handle);
        }
    }

    /// OpenPGP: the key in use and "Chọn khóa của bạn…".
    pub fn pgp_ui(&mut self, ui: &mut egui::Ui) {
        if !self.available() {
            return;
        }
        self.poll();
        ui.add_space(4.0);
        match self.view.as_ref().and_then(|v| v.pgp.as_deref()) {
            Some(fingerprint) => ui.label(format!("Khóa của bạn: {}", group_fingerprint(fingerprint))),
            None => ui.label(RichText::new("Chưa đặt khóa OpenPGP của bạn: chưa ký và giải mã được.").weak()),
        };
        let clicked = ui
            .add_enabled(!self.busy(), egui::Button::new(texts::on_this_system("Chọn khóa của bạn (tệp .asc xuất từ Kleopatra)…")))
            .on_hover_text(texts::on_this_system(
                "Trong Kleopatra: chuột phải vào khóa của bạn › Xuất… Khóa riêng vẫn ở trong Gpg4win.",
            ))
            .clicked();
        if clicked
            && let Some(path) = rfd::FileDialog::new()
                .set_title("Chọn khóa OpenPGP của bạn")
                .add_filter("OpenPGP", &["asc", "gpg", "pgp", "key"])
                .pick_file()
        {
            match std::fs::read(&path) {
                Ok(data) => self.use_pgp_certificate(data),
                Err(e) => self.note = Some((format!("Không đọc được tệp: {e}"), true)),
            }
        }
    }

    /// The note of the last job, shown under the security cards.
    pub fn note_ui(&self, ui: &mut egui::Ui) {
        if let Some((note, error)) = &self.note {
            let color = if *error { crate::theme::Palette::get(ui).danger } else { ui.visuals().text_color() };
            ui.label(RichText::new(note).color(color));
        }
    }
}

/// A fingerprint in groups of four, as Kleopatra shows it.
#[must_use]
pub fn group_fingerprint(fingerprint: &str) -> String {
    fingerprint.as_bytes().chunks(4).filter_map(|c| std::str::from_utf8(c).ok()).collect::<Vec<_>>().join(" ")
}

/// What went wrong setting or listing a key, for the user.
#[must_use]
pub fn own_key_error(e: &ErrorCode) -> String {
    match e {
        ErrorCode::CryptoIdentityMissing => texts::on_this_system(
            "Gpg4win (hoặc kho chứng thư) không có khóa riêng của khóa này: hãy chọn khóa \
             của chính bạn, đã có trong Kleopatra.",
        ),
        ErrorCode::PlatformFailure { .. } => {
            texts::on_this_system("Không kết nối được gpg-agent: cài Gpg4win, mở Kleopatra một lần rồi thử lại.")
        }
        ErrorCode::CryptoMalformed => "Tệp không phải khóa OpenPGP đọc được.".to_owned(),
        other => texts::error(other),
    }
}

#[cfg(test)]
mod tests {
    use vietmail_core_types::UtcTimestamp;

    use super::*;

    fn metadata(fp: &str) -> CertMetadata {
        CertMetadata {
            subject: "CN=An Nguyễn".into(),
            fingerprint_sha256: fp.into(),
            not_before: UtcTimestamp::from_millis(0),
            not_after: UtcTimestamp::from_millis(1_800_000_000_000),
        }
    }

    fn candidate(fp: &str, email_protection: bool) -> SmimeCandidate {
        SmimeCandidate { handle: KeyHandle(fp.into()), metadata: metadata(fp), email_protection }
    }

    #[test]
    fn the_store_list_reads_the_engine_answer_and_marks_the_certificate_in_use() {
        let view = keys_view(QueryResult::OwnKeys {
            smime: Some(metadata("aa")),
            pgp: None,
            candidates: vec![candidate("aa", true), candidate("bb", false)],
            store_error: None,
        })
        .unwrap();
        assert!(in_use(&view, &view.candidates[0]));
        assert!(!in_use(&view, &view.candidates[1]));
        assert!(certificate_label(&view.candidates[0].metadata).starts_with("CN=An Nguyễn · hạn đến "));
        let failed = keys_view(QueryResult::OwnKeys {
            smime: None,
            pgp: None,
            candidates: Vec::new(),
            store_error: Some(ErrorCode::CryptoIdentityMissing),
        })
        .unwrap();
        assert!(failed.store_error.unwrap().contains(&texts::on_this_system("Windows")));
        assert!(keys_view(QueryResult::Rules { rules: Vec::new() }).is_none());
    }

    #[test]
    fn without_the_app_link_nothing_is_offered_or_run() {
        let mut keys = OwnKeys::default();
        assert!(!keys.available());
        keys.use_certificate(KeyHandle("aa".into()));
        keys.use_pgp_certificate(b"key".to_vec());
        assert!(!keys.busy(), "no engine: nothing runs");
    }

    #[test]
    fn answers_are_shown_and_a_set_key_reads_the_list_again() {
        let mut keys = OwnKeys::default();
        keys.settle(Ok(KeysReply::Listed(KeysView { pgp: Some("ABCD1234".into()), ..KeysView::default() })));
        assert_eq!(keys.view.as_ref().and_then(|v| v.pgp.as_deref()), Some("ABCD1234"));
        keys.settle(Ok(KeysReply::Set("Đã đặt".into())));
        assert_eq!(keys.note, Some(("Đã đặt".into(), false)));
        keys.settle(Err(ErrorCode::CryptoIdentityMissing));
        assert!(keys.note.as_ref().is_some_and(|(n, e)| *e && n.contains(&texts::on_this_system("Kleopatra"))));
        assert_eq!(group_fingerprint("ABCD1234EF"), "ABCD 1234 EF");
    }
}
