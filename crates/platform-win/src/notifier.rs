//! System notifications as Windows toasts. The text is supplied by the app layer (localised)
//! through a renderer; it is inserted as XML text nodes, so nothing from a message is ever
//! parsed as toast markup.

use std::sync::Arc;

use vietmail_core_types::{ErrorCode, PlatformService};
use vietmail_ports::{Notification, Notifier};
use windows::Data::Xml::Dom::XmlDocument;
use windows::UI::Notifications::{NotificationSetting, ToastNotification, ToastNotificationManager, ToastTemplateType};
use windows::core::HSTRING;

/// Turns a notification into its title and body lines.
pub type Renderer = Arc<dyn Fn(&Notification) -> (String, String) + Send + Sync>;

/// Toasts for one AppUserModelID (the installer's Start-menu shortcut carries it).
pub struct ToastNotifier {
    app_id: String,
    render: Renderer,
}

impl ToastNotifier {
    #[must_use]
    pub fn new(app_id: &str, render: Renderer) -> Self {
        Self { app_id: app_id.to_owned(), render }
    }

    fn show(&self, title: &str, body: &str) -> windows::core::Result<bool> {
        let notifier = ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(self.app_id.as_str()))?;
        if notifier.Setting().is_ok_and(|s| s != NotificationSetting::Enabled) {
            // The user turned notifications off: honour it silently.
            return Ok(false);
        }
        let xml: XmlDocument = ToastNotificationManager::GetTemplateContent(ToastTemplateType::ToastText02)?;
        let lines = xml.GetElementsByTagName(&HSTRING::from("text"))?;
        for (at, text) in [(0_u32, title), (1, body)] {
            let node = xml.CreateTextNode(&HSTRING::from(text))?;
            lines.GetAt(at)?.AppendChild(&node)?;
        }
        let toast = ToastNotification::CreateToastNotification(&xml)?;
        notifier.Show(&toast)?;
        Ok(true)
    }
}

impl Notifier for ToastNotifier {
    fn notify(&self, notification: &Notification) -> Result<(), ErrorCode> {
        let (title, body) = (self.render)(notification);
        self.show(&title, &body).map(|_| ()).map_err(|_| ErrorCode::PlatformFailure { service: PlatformService::Notifications })
    }
}

#[cfg(test)]
mod tests {
    use vietmail_ports::NotificationKind;

    use super::*;

    /// Shows a real toast: needs an interactive desktop session, so it is opt-in.
    #[test]
    #[ignore = "shows a toast on the desktop; run manually"]
    fn shows_a_toast() {
        let render: Renderer = Arc::new(|n| match n.kind {
            NotificationKind::NewMail { count } => ("VietMail".into(), format!("{count} thư mới <b>&amp;</b>")),
            _ => ("VietMail".into(), String::new()),
        });
        // PowerShell's AUMID is registered on every Windows install.
        let t = ToastNotifier::new("{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\\WindowsPowerShell\\v1.0\\powershell.exe", render);
        t.notify(&Notification { account: None, kind: NotificationKind::NewMail { count: 3 } }).unwrap();
    }
}
