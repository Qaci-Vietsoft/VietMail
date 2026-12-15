//! System notifications as Windows toasts. The text is supplied by the app layer (localised)
//! through a renderer; it is inserted as XML text nodes, so nothing from a message is ever
//! parsed as toast markup.

#![allow(unsafe_code)]

use std::sync::{Arc, Mutex};
use vietmail_core_types::{AccountId, MessageId};
use windows::Foundation::TypedEventHandler;
use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
    IPersistFile, StructuredStorage::{PROPVARIANT, PVCHF_DEFAULT, PropVariantChangeType},
};
use windows::Win32::System::Variant::VT_LPWSTR;
use windows::Win32::UI::Shell::{
    IShellLinkW, PropertiesSystem::IPropertyStore, SetCurrentProcessExplicitAppUserModelID, ShellLink,
};
use windows::core::{GUID, Interface};

pub const APP_ID: &str = "VietSoft.VietMail";
static ACTIVATION: Mutex<Option<(AccountId, Option<MessageId>)>> = Mutex::new(None);

/// The next UI frame can consume this once. A group opens the account's Inbox.
#[must_use]
pub fn take_activation() -> Option<(AccountId, Option<MessageId>)> {
    ACTIVATION.lock().ok()?.take()
}

/// Register a per-user shortcut for unpackaged Windows builds, including Launcher installs.
///
/// # Errors
/// Returns a filesystem or Shell error. Desktop startup can continue without notifications.
pub fn register() -> Result<(), Box<dyn std::error::Error>> {
    let programs = std::path::PathBuf::from(std::env::var_os("APPDATA").ok_or("Thiếu APPDATA")?)
        .join(r"Microsoft\Windows\Start Menu\Programs\VietSoft");
    std::fs::create_dir_all(&programs)?;
    let file = HSTRING::from(programs.join("VietMail.lnk").as_os_str());
    let exe = HSTRING::from(std::env::current_exe()?.as_os_str());
    // SAFETY: Called on the main thread before the window is created. Both strings
    // live through Save and all COM references drop before balancing CoInitializeEx.
    unsafe {
        SetCurrentProcessExplicitAppUserModelID(&HSTRING::from(APP_ID))?;
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let result = save_link(&file, &exe);
        CoUninitialize();
        result?;
    }
    Ok(())
}

fn save_link(file: &HSTRING, exe: &HSTRING) -> windows::core::Result<()> {
    // System.AppUserModel.ID (PKEY_AppUserModel_ID).
    let key = PROPERTYKEY { fmtid: GUID::from_u128(0x9f4c2855_9f79_4b39_a8d0_e1d42de1d5f3), pid: 5 };
    // SAFETY: register initialized COM on this thread. The Shell copies the property
    // value and paths while their backing storage is still live.
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        link.SetPath(exe)?;
        let properties: IPropertyStore = link.cast()?;
        let mut value = PROPVARIANT::default();
        PropVariantChangeType(&mut value, &PROPVARIANT::from(APP_ID), PVCHF_DEFAULT, VT_LPWSTR)?;
        properties.SetValue(&key, &value)?;
        properties.Commit()?;
        link.cast::<IPersistFile>()?.Save(file, true)
    }
}

use vietmail_core_types::{ErrorCode, PlatformService};
use vietmail_ports::{Notification, Notifier};
use windows::Data::Xml::Dom::XmlDocument;
use windows::UI::Notifications::{NotificationSetting, ToastNotification, ToastNotificationManager, ToastTemplateType};
use windows::core::HSTRING;

/// Turns a notification into its title and body lines.
pub type Renderer = Arc<dyn Fn(&Notification) -> (String, String) + Send + Sync>;

/// Toasts for one AppUserModelID (registered by the desktop at startup).
pub struct ToastNotifier {
    app_id: String,
    render: Renderer,
}

impl ToastNotifier {
    #[must_use]
    pub fn new(app_id: &str, render: Renderer) -> Self {
        Self { app_id: app_id.to_owned(), render }
    }

    fn show(&self, title: &str, body: &str, notice: &Notification) -> windows::core::Result<bool> {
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
        let message = match notice.kind {
            vietmail_ports::NotificationKind::NewMail { message, .. } => message,
            _ => None,
        };
        let account = notice.account;
        toast.Activated(&TypedEventHandler::new(move |_, _| {
            if let Ok(mut target) = ACTIVATION.lock() {
                *target = account.map(|id| (id, message));
            }
            crate::instance::activate(std::process::id());
            Ok(())
        }))?;
        notifier.Show(&toast)?;
        Ok(true)
    }
}

impl Notifier for ToastNotifier {
    fn notify(&self, notification: &Notification) -> Result<(), ErrorCode> {
        let (title, body) = (self.render)(notification);
        self.show(&title, &body, notification).map(|_| ()).map_err(|_| ErrorCode::PlatformFailure { service: PlatformService::Notifications })
    }
}

#[cfg(test)]
mod tests {
    use vietmail_ports::NotificationKind;

    use super::*;

    #[test]
    fn activation_is_consumed_only_once() {
        let target = (AccountId::new(), Some(MessageId::new()));
        *ACTIVATION.lock().unwrap() = Some(target);
        assert_eq!(take_activation(), Some(target));
        assert_eq!(take_activation(), None);
    }

    #[test]
    fn creates_a_shell_link_without_installing_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("VietMail.lnk");
        let file = HSTRING::from(path.as_os_str());
        let exe = HSTRING::from(std::env::current_exe().unwrap().as_os_str());
        // SAFETY: This test thread balances COM initialization after all interfaces drop.
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
            let result = save_link(&file, &exe);
            CoUninitialize();
            result.unwrap();
        }
        let bytes = std::fs::read(path).unwrap();
        let id: Vec<_> = APP_ID.encode_utf16().flat_map(u16::to_le_bytes).collect();
        assert!(bytes.windows(id.len()).any(|w| w == id));
    }

    /// Shows a real toast: needs an interactive desktop session, so it is opt-in.
    #[test]
    #[ignore = "shows a toast on the desktop; run manually"]
    fn shows_a_toast() {
        let render: Renderer = Arc::new(|n| match n.kind {
            NotificationKind::NewMail { count, .. } => ("VietMail".into(), format!("{count} thư mới <b>&amp;</b>")),
            _ => ("VietMail".into(), String::new()),
        });
        register().unwrap();
        let t = ToastNotifier::new(APP_ID, render);
        t.notify(&Notification { account: None, kind: NotificationKind::NewMail { count: 3, message: None, sender: None, subject: None, address: None } }).unwrap();
    }
}
