//! System notifications in Notification Center. The text is supplied by the app layer (localised)
//! through a renderer and handed over as plain strings: nothing from a message is ever parsed as
//! markup.
//!
//! Notification Center only serves an app bundle: `currentNotificationCenter` raises an exception
//! in any other process, which would end it, so every use checks for the bundle first.
#![allow(unsafe_code)]

use std::sync::{Arc, Mutex};

use block2::{DynBlock, RcBlock};
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::{Bool, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{AnyThread, MainThreadMarker, define_class, msg_send};
use objc2_foundation::{NSBundle, NSError, NSOperationQueue, NSString, NSUUID};
use objc2_user_notifications::{
    UNAuthorizationOptions, UNMutableNotificationContent, UNNotification, UNNotificationDefaultActionIdentifier,
    UNNotificationPresentationOptions, UNNotificationRequest, UNNotificationResponse, UNNotificationSound,
    UNUserNotificationCenter, UNUserNotificationCenterDelegate,
};
use vietmail_core_types::{AccountId, ErrorCode, MessageId, PlatformService};
use vietmail_ports::{Notification, NotificationKind, Notifier};

/// Turns a notification into its title and body lines.
pub type Renderer = Arc<dyn Fn(&Notification) -> (String, String) + Send + Sync>;

static ACTIVATION: Mutex<Option<(AccountId, Option<MessageId>)>> = Mutex::new(None);
static WAKE: Mutex<Option<Box<dyn Fn() + Send>>> = Mutex::new(None);

/// The next UI frame can consume this once. A group opens the account's Inbox.
#[must_use]
pub fn take_activation() -> Option<(AccountId, Option<MessageId>)> {
    ACTIVATION.lock().ok()?.take()
}

/// `wake` asks the window for a frame when a notification was clicked: a click on a banner over the
/// active window sends that window no event of its own.
pub fn on_activation(wake: impl Fn() + Send + 'static) {
    if let Ok(mut slot) = WAKE.lock() {
        *slot = Some(Box::new(wake));
    }
}

/// Listens for clicks and asks the user, once, to allow notifications. To be called before the
/// window's event loop starts, so that a click that opens the app is not missed.
///
/// # Errors
/// When this process is not running from an app bundle. Desktop startup can continue without
/// notifications.
pub fn register() -> Result<(), Box<dyn std::error::Error>> {
    autoreleasepool(|_| {
        let center = center().ok_or("VietMail không chạy từ VietMail.app")?;
        let delegate = ClickListener::new();
        center.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        // The center does not keep its delegate alive; this one serves until the process ends.
        std::mem::forget(delegate);
        // The answer is macOS's to keep: it shows nothing for an app the user refused.
        let answered = RcBlock::new(|_: Bool, _: *mut NSError| {});
        center.requestAuthorizationWithOptions_completionHandler(
            UNAuthorizationOptions::Alert | UNAuthorizationOptions::Sound,
            &answered,
        );
        Ok(())
    })
}

/// This app's notification center; `None` outside an app bundle.
fn center() -> Option<Retained<UNUserNotificationCenter>> {
    let bundle = NSBundle::mainBundle();
    let in_app = bundle.bundleIdentifier().is_some() && bundle.bundlePath().to_string().ends_with(".app");
    in_app.then(UNUserNotificationCenter::currentNotificationCenter)
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and the class has no state or `Drop`.
    #[unsafe(super(NSObject))]
    struct ClickListener;

    // SAFETY: NSObjectProtocol has no safety requirements.
    unsafe impl NSObjectProtocol for ClickListener {}

    // SAFETY: both methods have the protocol's signatures and call their handler exactly once.
    unsafe impl UNUserNotificationCenterDelegate for ClickListener {
        /// Shown while VietMail is in front too, as Windows does.
        #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
        fn will_present(
            &self,
            _center: &UNUserNotificationCenter,
            _notification: &UNNotification,
            done: &DynBlock<dyn Fn(UNNotificationPresentationOptions)>,
        ) {
            done.call((UNNotificationPresentationOptions::Banner
                | UNNotificationPresentationOptions::List
                | UNNotificationPresentationOptions::Sound,));
        }

        #[unsafe(method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))]
        fn did_receive(
            &self,
            _center: &UNUserNotificationCenter,
            response: &UNNotificationResponse,
            done: &DynBlock<dyn Fn()>,
        ) {
            // SAFETY: an immutable string constant of the framework.
            let click = unsafe { UNNotificationDefaultActionIdentifier };
            if response.actionIdentifier().isEqualToString(click) {
                clicked(&response.notification().request().identifier().to_string());
            }
            done.call(());
        }
    }
);

impl ClickListener {
    fn new() -> Retained<Self> {
        let this = Self::alloc().set_ivars(());
        // SAFETY: NSObject's `init` takes no arguments and returns the object.
        unsafe { msg_send![super(this), init] }
    }
}

/// Keeps where the click leads and brings the window forward.
fn clicked(identifier: &str) {
    if let Ok(mut target) = ACTIVATION.lock() {
        *target = target_of(identifier);
    }
    let show = RcBlock::new(|| {
        if let Some(mtm) = MainThreadMarker::new() {
            crate::instance::show_windows(mtm);
        }
        if let Ok(wake) = WAKE.lock()
            && let Some(wake) = &*wake
        {
            wake();
        }
    });
    // SAFETY: the block captures nothing, so it may move to the main thread.
    unsafe { NSOperationQueue::mainQueue().addOperationWithBlock(&show) };
}

/// The identifier of a notification: where its click leads, then a part that makes it unique. It
/// stays with the notification, so a click also works after VietMail was closed and opened again.
fn identifier(notice: &Notification, unique: &str) -> String {
    let account = notice.account.map(|id| id.to_string()).unwrap_or_default();
    let message = match notice.kind {
        NotificationKind::NewMail { message, .. } => message.map(|id| id.to_string()).unwrap_or_default(),
        _ => String::new(),
    };
    format!("{account}/{message}/{unique}")
}

fn target_of(identifier: &str) -> Option<(AccountId, Option<MessageId>)> {
    let mut parts = identifier.split('/');
    let account = parts.next()?.parse().ok()?;
    Some((account, parts.next().and_then(|id| id.parse().ok())))
}

/// `UNMutableNotificationContent.body` reads `%` as the start of a printf escape; `%%` shows one.
fn body_text(text: &str) -> String {
    text.replace('%', "%%")
}

/// Notifications of this app in Notification Center.
pub struct CenterNotifier {
    render: Renderer,
}

impl CenterNotifier {
    #[must_use]
    pub fn new(render: Renderer) -> Self {
        Self { render }
    }
}

impl Notifier for CenterNotifier {
    fn notify(&self, notification: &Notification) -> Result<(), ErrorCode> {
        let (title, body) = (self.render)(notification);
        autoreleasepool(|_| {
            let center =
                center().ok_or(ErrorCode::PlatformFailure { service: PlatformService::Notifications })?;
            let content = UNMutableNotificationContent::new();
            content.setTitle(&NSString::from_str(&title));
            content.setBody(&NSString::from_str(&body_text(&body)));
            content.setSound(Some(&UNNotificationSound::defaultSound()));
            let id = NSString::from_str(&identifier(notification, &NSUUID::UUID().UUIDString().to_string()));
            // No trigger: shown at once. When the user turned notifications off, macOS drops the
            // request; that is honoured silently.
            let request = UNNotificationRequest::requestWithIdentifier_content_trigger(&id, &content, None);
            center.addNotificationRequest_withCompletionHandler(&request, None);
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn new_mail(account: Option<AccountId>, message: Option<MessageId>) -> Notification {
        let kind = NotificationKind::NewMail { count: 1, message, sender: None, subject: None, address: None };
        Notification { account, kind }
    }

    #[test]
    fn a_click_leads_to_its_message_and_is_consumed_only_once() {
        let (account, message) = (AccountId::new(), MessageId::new());
        let target = target_of(&identifier(&new_mail(Some(account), Some(message)), "1"));
        assert_eq!(target, Some((account, Some(message))));
        assert_eq!(target_of(&identifier(&new_mail(Some(account), None), "2")), Some((account, None)), "a group");
        assert_eq!(target_of(&identifier(&new_mail(None, None), "3")), None);
        assert_eq!(target_of("something else"), None);

        *ACTIVATION.lock().unwrap() = target;
        assert_eq!(take_activation(), target);
        assert_eq!(take_activation(), None);
    }

    #[test]
    fn a_percent_sign_in_the_message_stays_visible() {
        assert_eq!(body_text("Giảm 50% <b>"), "Giảm 50%% <b>");
    }

    /// The test program is not an app bundle: Notification Center would end it.
    #[test]
    fn without_an_app_bundle_notifications_are_refused_not_fatal() {
        assert!(register().is_err());
        let notifier = CenterNotifier::new(Arc::new(|_| ("VietMail".into(), "Thư mới".into())));
        let refused = ErrorCode::PlatformFailure { service: PlatformService::Notifications };
        assert_eq!(notifier.notify(&new_mail(None, None)), Err(refused));
    }
}
