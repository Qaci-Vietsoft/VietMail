//! System notifications through the desktop's notification service (`org.freedesktop.Notifications`).
//! The text is supplied by the app layer (localised) through a renderer. The service may read the
//! body as markup, so everything from a message is escaped there.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use futures_util::StreamExt as _;
use vietmail_core_types::{AccountId, ErrorCode, MessageId, PlatformService};
use vietmail_ports::{Notification, NotificationKind, Notifier};
use zbus::{Connection, Proxy, Variant};

/// Turns a notification into its title and body lines.
pub type Renderer = Arc<dyn Fn(&Notification) -> (String, String) + Send + Sync>;
type Target = (AccountId, Option<MessageId>);

const SERVICE: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";
/// The action of a click on the notification itself.
const CLICK: &str = "default";
/// Notifications whose click is still remembered.
const MAX_REMEMBERED: usize = 200;

static CONNECTION: OnceLock<Connection> = OnceLock::new();
static ACTIVATION: Mutex<Option<Target>> = Mutex::new(None);
/// Where a click on each notification shown leads, oldest first.
static SHOWN: Mutex<Vec<(u32, Target)>> = Mutex::new(Vec::new());

/// The next UI frame can consume this once. A group opens the account's Inbox.
#[must_use]
pub fn take_activation() -> Option<Target> {
    ACTIVATION.lock().ok()?.take()
}

/// Connects to the session bus and listens for clicks.
///
/// # Errors
/// When there is no session bus. Desktop startup can continue without notifications.
pub fn register() -> Result<(), Box<dyn std::error::Error>> {
    let connection = zbus::block_on(Connection::session())?;
    let mut clicks = zbus::block_on(async {
        let service = Proxy::new(&connection, SERVICE, PATH, SERVICE).await?;
        service.receive_signal("ActionInvoked").await
    })?;
    CONNECTION.set(connection).map_err(|_| "đã đăng ký")?;
    std::thread::Builder::new().name("vietmail-notify".into()).spawn(move || {
        while let Some(signal) = zbus::block_on(clicks.next()) {
            if let Ok((id, action)) = signal.body().deserialize::<(u32, String)>()
                && action == CLICK
            {
                clicked(id);
            }
        }
    })?;
    Ok(())
}

fn remember(id: u32, target: Target) {
    if let Ok(mut shown) = SHOWN.lock() {
        shown.retain(|(old, _)| *old != id);
        shown.push((id, target));
        let excess = shown.len().saturating_sub(MAX_REMEMBERED);
        shown.drain(..excess);
    }
}

/// Keeps where the click leads and brings the window forward. The signal also reaches VietMail for
/// other programs' notifications: their numbers are not in the list.
fn clicked(id: u32) {
    let target = SHOWN.lock().ok().and_then(|shown| shown.iter().find(|(known, _)| *known == id).map(|(_, t)| *t));
    if let Some(target) = target
        && let Ok(mut activation) = ACTIVATION.lock()
    {
        *activation = Some(target);
        drop(activation);
        crate::instance::show_window();
    }
}

fn target_of(notice: &Notification) -> Option<Target> {
    let message = match notice.kind {
        NotificationKind::NewMail { message, .. } => message,
        _ => None,
    };
    Some((notice.account?, message))
}

fn escaped(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// Notifications of this app on the desktop.
pub struct DesktopNotifier {
    render: Renderer,
}

impl DesktopNotifier {
    #[must_use]
    pub fn new(render: Renderer) -> Self {
        Self { render }
    }
}

impl Notifier for DesktopNotifier {
    fn notify(&self, notification: &Notification) -> Result<(), ErrorCode> {
        let failed = || ErrorCode::PlatformFailure { service: PlatformService::Notifications };
        let connection = CONNECTION.get().ok_or_else(failed)?;
        let (title, body) = (self.render)(notification);
        let hints = HashMap::from([("category", Variant::from("email.arrived"))]);
        // Name, notification to replace, icon, title, body, actions, hints, time on screen (the desktop's).
        let request = ("VietMail", 0_u32, "mail-unread", title, escaped(&body), [CLICK, "Mở"].as_slice(), hints, -1_i32);
        let reply = zbus::block_on(connection.call_method(Some(SERVICE), PATH, Some(SERVICE), "Notify", &request))
            .map_err(|_| failed())?;
        let id = reply.body().deserialize::<u32>().map_err(|_| failed())?;
        if let Some(target) = target_of(notification) {
            remember(id, target);
        }
        Ok(())
    }
}

/// The click test needs a session bus without a notification service: see `scripts/test-linux.sh`.
#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    /// The desktop's side: keeps the body it was asked to show.
    struct Desktop(Arc<Mutex<Option<(String, String)>>>);

    #[zbus::interface(name = "org.freedesktop.Notifications")]
    impl Desktop {
        #[allow(clippy::too_many_arguments)]
        fn notify(
            &self,
            _app: String,
            _replaces: u32,
            _icon: String,
            title: String,
            body: String,
            actions: Vec<String>,
            _hints: HashMap<String, zbus::OwnedVariant>,
            _timeout: i32,
        ) -> u32 {
            assert_eq!(actions[0], CLICK);
            *self.0.lock().unwrap() = Some((title, body));
            42
        }
    }

    fn new_mail(account: Option<AccountId>, message: Option<MessageId>) -> Notification {
        let kind = NotificationKind::NewMail { count: 1, message, sender: None, subject: None, address: None };
        Notification { account, kind }
    }

    #[test]
    fn a_click_leads_to_its_message_and_is_consumed_only_once() {
        let (account, message) = (AccountId::new(), MessageId::new());
        assert_eq!(target_of(&new_mail(Some(account), None)), Some((account, None)), "a group");
        assert_eq!(target_of(&new_mail(None, None)), None);

        remember(7, target_of(&new_mail(Some(account), Some(message))).unwrap());
        clicked(8);
        assert_eq!(take_activation(), None, "another program's notification");
        clicked(7);
        assert_eq!(take_activation(), Some((account, Some(message))));
        assert_eq!(take_activation(), None);

        // The same through the session bus.
        let shown = Arc::new(Mutex::new(None));
        let desktop = zbus::block_on(async {
            let desktop = Desktop(Arc::clone(&shown));
            zbus::connection::Builder::session().name(SERVICE).serve_at(PATH, desktop).build().await
        })
        .unwrap();
        register().unwrap();
        let notifier = DesktopNotifier::new(Arc::new(|_| ("An".into(), "Báo giá <1>".into())));
        notifier.notify(&new_mail(Some(account), Some(message))).unwrap();
        assert_eq!(shown.lock().unwrap().take(), Some(("An".into(), "Báo giá &lt;1&gt;".into())));
        let click = desktop.emit_signal(None::<&str>, PATH, SERVICE, "ActionInvoked", &(42_u32, CLICK));
        zbus::block_on(click).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let activation = std::iter::from_fn(|| (Instant::now() < deadline).then(take_activation))
            .inspect(|_| std::thread::sleep(Duration::from_millis(10)))
            .find_map(|activation| activation);
        assert_eq!(activation, Some((account, Some(message))));
    }

    #[test]
    fn text_from_a_message_is_never_markup() {
        assert_eq!(escaped("<b>Giảm 50%</b> & hơn"), "&lt;b&gt;Giảm 50%&lt;/b&gt; &amp; hơn");
    }
}
