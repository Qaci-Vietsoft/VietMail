//! VietCalendar handoffs through a local directory or the VietCalendar API.

use std::fs::{self, File};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use url::Url;
use vietmail_core_types::{
    AccountId, CalendarEvent, ErrorCode, PlatformService, Protocol, RequiredCapability, RsvpResponse, SafeFileName,
};
use vietmail_net::http::{Auth, HttpClient, HttpResponse};
use vietmail_net::tls::TrustAnchors;
use vietmail_ports::{CalendarAction, CalendarBridge, CalendarHandoff, Clock, SecretString, SystemClock};
use zeroize::Zeroizing;

use crate::launcher_apps::start;
use crate::suite_apps::{can_start, is_bundle};

/// Optional configuration in the VietMail data directory.
pub const CALENDAR_BRIDGE_FILE: &str = "calendar-bridge.json";
const LINKS_FILE: &str = "calendar-links.json";
const BAD_RESPONSE: ErrorCode = ErrorCode::ProtocolViolation { protocol: Protocol::Http };
const NO_BRIDGE: ErrorCode = ErrorCode::CapabilityMissing { capability: RequiredCapability::CalendarBridge };

/// Writes a complete JSON and iCalendar pair before publishing it for consumption.
#[derive(Debug)]
pub struct FileCalendarBridge {
    drop_dir: PathBuf,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DirectoryConfig {
    drop_dir: PathBuf,
}

#[derive(Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
enum TaggedConfig {
    Directory {
        drop_dir: PathBuf,
    },
    Http {
        base_url: String,
        calendar_id: Option<String>,
        bearer_token: Option<String>,
        email: Option<String>,
        password: Option<String>,
        deep_link_scheme: Option<String>,
        desktop_executable: Option<PathBuf>,
    },
}

#[derive(Deserialize)]
#[serde(untagged)]
enum ConfigFile {
    Tagged(TaggedConfig),
    Legacy(DirectoryConfig),
}

enum CalendarAuth {
    None,
    Bearer(SecretString),
    Login { email: String, password: SecretString },
}

struct HttpConfig {
    base_url: Url,
    calendar_id: Option<String>,
    auth: CalendarAuth,
    deep_link_scheme: String,
    desktop_executable: Option<PathBuf>,
}

/// Validated configuration. Credentials are private and omitted from the status view.
///
/// Directory configuration uses `{"drop_dir":"<absolute path>"}` or adds `"mode":"directory"`.
/// HTTP configuration uses `{"mode":"http","base_url":"http://127.0.0.1:3000"}`.
/// It can set `calendar_id` and one authentication method (`bearer_token` or `email` and
/// `password`). The protocol defaults to `vietcalendar`. The installer can set
/// `deep_link_scheme` within the `vietcalendar-*` namespace and an absolute `desktop_executable`.
pub struct CalendarBridgeConfig {
    mode: CalendarMode,
}

enum CalendarMode {
    Directory(PathBuf),
    Http(Box<HttpConfig>),
}

/// The configured destination, suitable for display in Settings.
pub enum CalendarTarget<'a> {
    Directory(&'a Path),
    Http { base_url: &'a str, calendar_id: Option<&'a str> },
}

impl CalendarBridgeConfig {
    /// Reads the bridge configuration. A missing file leaves the integration disabled.
    ///
    /// # Errors
    /// I/O errors or `storage_corrupted` for invalid configuration.
    pub fn load(path: &Path) -> Result<Option<Self>, ErrorCode> {
        let Some(bytes) = read_optional(path)? else { return Ok(None) };
        let config = serde_json::from_slice(&Zeroizing::new(bytes)).map_err(|_| ErrorCode::StorageCorrupted)?;
        let mode = match config {
            ConfigFile::Legacy(DirectoryConfig { drop_dir })
            | ConfigFile::Tagged(TaggedConfig::Directory { drop_dir }) => {
                if !drop_dir.is_absolute() {
                    return Err(ErrorCode::StorageCorrupted);
                }
                CalendarMode::Directory(drop_dir)
            }
            ConfigFile::Tagged(TaggedConfig::Http {
                base_url,
                calendar_id,
                bearer_token,
                email,
                password,
                deep_link_scheme,
                desktop_executable,
            }) => {
                let bad = ErrorCode::StorageCorrupted;
                let base_url = Url::parse(&base_url).map_err(|_| bad.clone())?;
                let local_http = vietmail_net::http::is_loopback_http(&base_url)
                    || (base_url.scheme() == "http" && base_url.host_str() == Some("localhost"));
                let deep_link_scheme = deep_link_scheme.unwrap_or_else(|| "vietcalendar".to_owned());
                if !(base_url.scheme() == "https" || local_http)
                    || !base_url.username().is_empty()
                    || base_url.password().is_some()
                    || base_url.query().is_some()
                    || base_url.fragment().is_some()
                    || calendar_id.as_deref().is_some_and(|id| !valid_id(id))
                    || !valid_scheme(&deep_link_scheme)
                    || desktop_executable.as_ref().is_some_and(|path| !path.is_absolute())
                {
                    return Err(bad);
                }
                let auth = match (bearer_token, email, password) {
                    (None, None, None) => CalendarAuth::None,
                    (Some(token), None, None) if !token.is_empty() => CalendarAuth::Bearer(SecretString::new(token)),
                    (None, Some(email), Some(password)) if !email.trim().is_empty() && !password.is_empty() => {
                        CalendarAuth::Login { email, password: SecretString::new(password) }
                    }
                    _ => return Err(bad),
                };
                CalendarMode::Http(Box::new(HttpConfig {
                    base_url,
                    calendar_id,
                    auth,
                    deep_link_scheme,
                    desktop_executable,
                }))
            }
        };
        Ok(Some(Self { mode }))
    }

    /// The destination without login details.
    #[must_use]
    pub fn target(&self) -> CalendarTarget<'_> {
        match &self.mode {
            CalendarMode::Directory(path) => CalendarTarget::Directory(path),
            CalendarMode::Http(config) => {
                CalendarTarget::Http { base_url: config.base_url.as_str(), calendar_id: config.calendar_id.as_deref() }
            }
        }
    }
}

pub(crate) struct CalendarIntegration {
    config: CalendarBridgeConfig,
    links_path: PathBuf,
    links_lock: Mutex<()>,
    http: Option<HttpClient>,
    runtime: tokio::runtime::Handle,
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
struct EventKey {
    base_url: String,
    configured_calendar_id: Option<String>,
    account: AccountId,
    organizer: Option<String>,
    uid: String,
}

#[derive(Serialize, Deserialize)]
struct EventLink {
    key: EventKey,
    calendar_id: String,
    event_id: String,
}

#[derive(Deserialize)]
struct Calendar {
    id: String,
    #[serde(default, alias = "isDefault", alias = "is_default", alias = "default")]
    primary: bool,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum CalendarList {
    Array(Vec<Calendar>),
    Calendars { calendars: Vec<Calendar> },
    Data { data: Vec<Calendar> },
}

#[derive(Default, Deserialize)]
struct ImportResult {
    #[serde(alias = "id", alias = "eventId")]
    event_id: Option<String>,
    #[serde(default, alias = "eventIds")]
    event_ids: Vec<String>,
}

#[derive(Serialize)]
struct Login<'a> {
    email: &'a str,
    password: &'a str,
}

#[derive(Deserialize)]
struct LoginReply<'a> {
    #[serde(borrow)]
    token: Option<&'a str>,
    #[serde(borrow)]
    access_token: Option<&'a str>,
    #[serde(borrow, rename = "accessToken")]
    camel_case_token: Option<&'a str>,
}

impl CalendarIntegration {
    pub(crate) fn load(data_dir: &Path, trust: &TrustAnchors) -> Result<Option<Arc<Self>>, ErrorCode> {
        let Some(config) = CalendarBridgeConfig::load(&data_dir.join(CALENDAR_BRIDGE_FILE))? else {
            return Ok(None);
        };
        let http = matches!(&config.mode, CalendarMode::Http(_))
            .then(|| HttpClient::with_loopback_http(trust, crate::NETWORK_TIMEOUT))
            .transpose()?;
        Ok(Some(Arc::new(Self {
            config,
            links_path: data_dir.join(LINKS_FILE),
            links_lock: Mutex::new(()),
            http,
            runtime: tokio::runtime::Handle::current(),
        })))
    }

    fn load_links(&self) -> Result<Vec<EventLink>, ErrorCode> {
        read_optional(&self.links_path)?.map_or_else(
            || Ok(Vec::new()),
            |bytes| serde_json::from_slice(&bytes).map_err(|_| ErrorCode::StorageCorrupted),
        )
    }

    fn save_link(&self, link: EventLink) -> Result<(), ErrorCode> {
        let _guard = self.links_lock.lock().map_err(|_| ErrorCode::StorageCorrupted)?;
        let mut links = self.load_links()?;
        links.retain(|entry| entry.key != link.key || entry.calendar_id != link.calendar_id);
        links.push(link);
        let dir = self.links_path.parent().ok_or(ErrorCode::StorageCorrupted)?;
        let mut staging = tempfile::NamedTempFile::new_in(dir)?;
        serde_json::to_writer(staging.as_file_mut(), &links).map_err(|_| ErrorCode::StorageCorrupted)?;
        staging.as_file().sync_all()?;
        staging.persist(&self.links_path).map_err(|error| ErrorCode::from(error.error))?;
        Ok(())
    }

    fn uri(&self, account: AccountId, event: &CalendarEvent) -> Result<String, ErrorCode> {
        let CalendarMode::Http(config) = &self.config.mode else { return Ok("vietcalendar://".to_owned()) };
        let key = config.key(account, event);
        let mut uri = format!("{}://", config.deep_link_scheme);
        if let Some(link) =
            self.load_links()?.into_iter().rev().find(|link| link.key == key && valid_id(&link.event_id))
        {
            uri.push_str("event/");
            uri.push_str(&link.event_id);
        }
        Ok(uri)
    }

    pub(crate) fn open(&self, account: AccountId, event: &CalendarEvent) -> Result<(), ErrorCode> {
        let uri = self.uri(account, event)?;
        #[cfg(any(windows, target_os = "macos"))]
        if vietmail_platform_win::browser::open_vietcalendar(&uri).is_ok() {
            return Ok(());
        }
        if let CalendarMode::Http(config) = &self.config.mode
            && let Some(executable) = &config.desktop_executable
            && can_start(executable)
        {
            if is_bundle(executable) {
                return start(None, executable, Some(Path::new(&uri))).map_err(|_| launch_failed());
            }
            return std::process::Command::new(executable).arg(uri).spawn().map(|_| ()).map_err(|_| launch_failed());
        }
        Err(launch_failed())
    }

    async fn deliver_http(
        &self,
        client: &HttpClient,
        config: &HttpConfig,
        handoff: &CalendarHandoff,
    ) -> Result<(), ErrorCode> {
        // The import API inserts events even for METHOD:CANCEL. Sending a cancellation there
        // could create a cancelled meeting. Directory mode supports cancellation handoffs.
        let CalendarAction::Respond { response } = handoff.action else { return Err(NO_BRIDGE) };
        let ics = vietmail_model::ical::calendar_handoff(&handoff.event, false, SystemClock::new().now_utc())?;
        let token = config.token(client).await?;
        let auth = token.as_ref().map_or(Auth::None, |token| Auth::Bearer(token));
        let calendar_id = config.calendar(client, &auth).await?;
        let url = config.endpoint(&["calendars", &calendar_id, "import"])?;
        let imported =
            successful(client.post(url.as_str(), &auth, "text/calendar; charset=utf-8", ics.into_bytes()).await?)?;
        let result: ImportResult = if imported.is_empty() {
            ImportResult::default()
        } else {
            serde_json::from_slice(&imported).map_err(|_| BAD_RESPONSE)?
        };
        let key = config.key(handoff.account, &handoff.event);
        let event_id = if let Some(id) = result.event_id.or_else(|| result.event_ids.into_iter().next()) {
            if !valid_id(&id) {
                return Err(BAD_RESPONSE);
            }
            self.save_link(EventLink { key, calendar_id, event_id: id.clone() })?;
            Some(id)
        } else {
            // The importer can return only {created, skipped}. An occurrence title or date
            // does not identify an iCalendar UID.
            self.load_links()?
                .into_iter()
                .find(|link| link.key == key && link.calendar_id == calendar_id && valid_id(&link.event_id))
                .map(|link| link.event_id)
        };
        if let Some(id) = event_id {
            let url = config.endpoint(&["events", &id, "rsvp"])?;
            let answer = match response {
                RsvpResponse::Accepted => "yes",
                RsvpResponse::Tentative => "maybe",
                RsvpResponse::Declined => "no",
            };
            let body = serde_json::to_vec(&serde_json::json!({ "answer": answer })).map_err(|_| BAD_RESPONSE)?;
            let reply = client.put(url.as_str(), &auth, "application/json", body).await?;
            if reply.status == 405 {
                let body = serde_json::to_vec(&serde_json::json!({ "status": response })).map_err(|_| BAD_RESPONSE)?;
                successful(client.post(url.as_str(), &auth, "application/json", body).await?)?;
            } else {
                successful(reply)?;
            }
        }
        Ok(())
    }
}

impl HttpConfig {
    fn key(&self, account: AccountId, event: &CalendarEvent) -> EventKey {
        EventKey {
            base_url: self.base_url.as_str().to_owned(),
            configured_calendar_id: self.calendar_id.clone(),
            account,
            organizer: event.organizer.as_ref().map(|address| address.addr.clone()),
            uid: event.uid.clone(),
        }
    }

    fn endpoint(&self, tail: &[&str]) -> Result<Url, ErrorCode> {
        let mut url = self.base_url.clone();
        // Pin cleartext localhost to loopback even if the machine's resolver is misconfigured.
        if url.scheme() == "http" && url.host_str() == Some("localhost") {
            url.set_host(Some("127.0.0.1")).map_err(|_| ErrorCode::StorageCorrupted)?;
        }
        url.path_segments_mut()
            .map_err(|()| ErrorCode::StorageCorrupted)?
            .pop_if_empty()
            .extend(["api", "v1"])
            .extend(tail.iter().copied());
        Ok(url)
    }

    async fn token(&self, client: &HttpClient) -> Result<Option<SecretString>, ErrorCode> {
        match &self.auth {
            CalendarAuth::None => Ok(None),
            CalendarAuth::Bearer(token) => Ok(Some(token.clone())),
            CalendarAuth::Login { email, password } => {
                let url = self.endpoint(&["auth", "login"])?;
                let body = Zeroizing::new(serde_json::to_vec(&Login { email, password }).map_err(|_| BAD_RESPONSE)?);
                let (reply, cookie) = client.post_json_for_cookie(url.as_str(), &body, "vc_session").await?;
                let reply = Zeroizing::new(successful(reply)?);
                if cookie.is_some() {
                    return Ok(cookie);
                }
                let data: LoginReply<'_> = serde_json::from_slice(&reply).map_err(|_| BAD_RESPONSE)?;
                let token = [data.token, data.access_token, data.camel_case_token]
                    .into_iter()
                    .flatten()
                    .find(|token| !token.is_empty())
                    .ok_or(BAD_RESPONSE)?;
                Ok(Some(SecretString::new(token.to_owned())))
            }
        }
    }

    async fn calendar(&self, client: &HttpClient, auth: &Auth<'_>) -> Result<String, ErrorCode> {
        if let Some(id) = &self.calendar_id {
            return Ok(id.clone());
        }
        let url = self.endpoint(&["calendars"])?;
        let reply = successful(client.get(url.as_str(), auth, 1024 * 1024).await?)?;
        let calendars = match serde_json::from_slice(&reply).map_err(|_| BAD_RESPONSE)? {
            CalendarList::Array(list)
            | CalendarList::Calendars { calendars: list }
            | CalendarList::Data { data: list } => list,
        };
        let chosen = calendars.iter().find(|cal| cal.primary).or_else(|| calendars.first()).ok_or(BAD_RESPONSE)?;
        if valid_id(&chosen.id) { Ok(chosen.id.clone()) } else { Err(BAD_RESPONSE) }
    }
}

fn successful(response: HttpResponse) -> Result<Vec<u8>, ErrorCode> {
    match response.status {
        200..=299 => Ok(response.body),
        500..=599 => Err(ErrorCode::ServerTemporarilyUnavailable { protocol: Protocol::Http }),
        _ => Err(ErrorCode::ServerRejected { protocol: Protocol::Http }),
    }
}

pub(crate) fn launch_failed() -> ErrorCode {
    ErrorCode::PlatformFailure { service: PlatformService::Browser }
}

impl CalendarBridge for CalendarIntegration {
    fn deliver(&self, handoff: &CalendarHandoff) -> Result<(), ErrorCode> {
        self.deliver_with_approval(handoff, true)
    }

    fn deliver_with_approval(&self, handoff: &CalendarHandoff, pending_approval: bool) -> Result<(), ErrorCode> {
        match &self.config.mode {
            CalendarMode::Directory(drop_dir) => {
                FileCalendarBridge { drop_dir: drop_dir.clone() }.deliver_with_approval(handoff, pending_approval)
            }
            CalendarMode::Http(config) => {
                if pending_approval {
                    return Err(ErrorCode::InvalidTransition {
                        from: "pending_approval".into(),
                        to: "calendar_handoff".into(),
                    });
                }
                let client = self.http.as_ref().ok_or(NO_BRIDGE)?;
                // The engine calls the synchronous port from block_in_place.
                self.runtime.block_on(self.deliver_http(client, config, handoff))
            }
        }
    }
}

/// Writes `event` as an `.ics` file in `dir`, beside any file already of that name. The same
/// event saved again gives the file already there.
pub(crate) fn save_event(dir: &Path, event: &CalendarEvent) -> Result<PathBuf, ErrorCode> {
    let ics = vietmail_model::ical::calendar_handoff(event, false, SystemClock::new().now_utc())?;
    // Only the time it was written differs between two copies.
    let same = |old: &[u8]| {
        let lines = |text: &str| text.lines().filter(|l| !l.starts_with("DTSTAMP:")).map(str::to_owned).collect::<Vec<_>>();
        std::str::from_utf8(old).is_ok_and(|old| lines(old) == lines(&ics))
    };
    let title = event.summary.replace(['/', '\\'], "-");
    let title: String = title.chars().take(80).collect();
    let name = SafeFileName::sanitize(&format!("Lời mời - {}", if title.trim().is_empty() { "VietMail" } else { title.trim() }));
    for copy in 1..100 {
        let suffix = if copy == 1 { String::new() } else { format!(" ({copy})") };
        let path = dir.join(format!("{}{suffix}.ics", name.as_str()));
        match write_synced(&path, ics.as_bytes()) {
            Ok(()) => return Ok(path),
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {
                if read_optional(&path)?.is_some_and(|old| same(&old)) {
                    return Ok(path);
                }
            }
            Err(error) => return Err(error.into()),
        }
    }
    Err(std::io::Error::from(ErrorKind::AlreadyExists).into())
}

fn read_optional(path: &Path) -> Result<Option<Vec<u8>>, ErrorCode> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id != "."
        && id != ".."
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~'))
}

fn valid_scheme(scheme: &str) -> bool {
    scheme == "vietcalendar"
        || scheme.strip_prefix("vietcalendar-").is_some_and(|suffix| {
            !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        })
}

#[derive(Serialize)]
struct Metadata<'a> {
    version: u32,
    account: AccountId,
    event: &'a CalendarEvent,
    action: &'static str,
    pending_approval: bool,
    rsvp_response: Option<RsvpResponse>,
    ics_file: &'static str,
}

impl FileCalendarBridge {
    /// Reads the local configuration. A missing file leaves the bridge disabled.
    ///
    /// # Errors
    /// I/O errors or `storage_corrupted` for invalid configuration.
    pub fn load(path: &Path) -> Result<Option<Self>, ErrorCode> {
        match CalendarBridgeConfig::load(path)?.map(|config| config.mode) {
            None => Ok(None),
            Some(CalendarMode::Directory(drop_dir)) => Ok(Some(Self { drop_dir })),
            Some(CalendarMode::Http(_)) => Err(ErrorCode::StorageCorrupted),
        }
    }

    /// The directory VietCalendar picks hand-offs up from.
    #[must_use]
    pub fn drop_dir(&self) -> &Path {
        &self.drop_dir
    }
}

impl CalendarBridge for FileCalendarBridge {
    fn deliver(&self, handoff: &CalendarHandoff) -> Result<(), ErrorCode> {
        self.deliver_with_approval(handoff, true)
    }

    fn deliver_with_approval(&self, handoff: &CalendarHandoff, pending_approval: bool) -> Result<(), ErrorCode> {
        let (action, rsvp_response) = match handoff.action {
            CalendarAction::Respond { response } => ("respond", Some(response)),
            CalendarAction::Cancel => ("cancel", None),
        };
        let ics = vietmail_model::ical::calendar_handoff(
            &handoff.event,
            rsvp_response.is_none(),
            SystemClock::new().now_utc(),
        )?;
        let metadata = Metadata {
            version: 1,
            account: handoff.account,
            event: &handoff.event,
            action,
            pending_approval,
            rsvp_response,
            ics_file: "event.ics",
        };
        let json = serde_json::to_vec(&metadata).map_err(|_| ErrorCode::StorageCorrupted)?;

        fs::create_dir_all(&self.drop_dir)?;
        let staging = tempfile::Builder::new().prefix(".vietmail-").tempdir_in(&self.drop_dir)?;
        write_synced(&staging.path().join(metadata.ics_file), ics.as_bytes())?;
        write_synced(&staging.path().join("handoff.json"), &json)?;
        // A single same-directory rename makes both files visible to the consumer together.
        let published = self.drop_dir.join(format!("vietmail-{}", uuid::Uuid::now_v7()));
        fs::rename(staging.path(), published)?;
        Ok(())
    }
}

fn write_synced(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut file = File::create_new(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;
    use vietmail_core_types::{InputField, ItipMethod};
    use vietmail_model::ical::parse_calendar;

    #[test]
    fn configuration_requires_an_absolute_drop_directory() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join(CALENDAR_BRIDGE_FILE);
        assert!(FileCalendarBridge::load(&config).unwrap().is_none());
        fs::write(&config, r#"{"drop_dir":"relative"}"#).unwrap();
        assert!(matches!(FileCalendarBridge::load(&config), Err(ErrorCode::StorageCorrupted)));
    }

    #[test]
    fn an_event_for_import_is_saved_once_under_a_safe_name() {
        let dir = tempfile::tempdir().unwrap();
        let mut event = parse_calendar(
            "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:u1\r\nDTSTART:20261210T140000Z\r\nDTEND:20261210T150000Z\r\n\
             SUMMARY:Họp dự án A/B: tuần 2?\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"
                .as_bytes(),
        )
        .unwrap()
        .events
        .remove(0);
        let first = save_event(dir.path(), &event).unwrap();
        assert_eq!(first, dir.path().join("Lời mời - Họp dự án A-B_ tuần 2_.ics"));
        assert_eq!(parse_calendar(&fs::read(&first).unwrap()).unwrap().events, [event.clone()]);
        assert_eq!(save_event(dir.path(), &event).unwrap(), first, "no second copy");
        // Another meeting of the same name does not replace the first.
        event.uid = "u2".into();
        let second = save_event(dir.path(), &event).unwrap();
        assert_eq!(second, dir.path().join("Lời mời - Họp dự án A-B_ tuần 2_ (2).ics"));
        assert_eq!(parse_calendar(&fs::read(&first).unwrap()).unwrap().events[0].uid, "u1");
    }

    #[test]
    fn invalid_events_are_not_published_and_trusted_events_keep_their_approval() {
        let dir = tempfile::tempdir().unwrap();
        let mut event = parse_calendar(
            b"BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:unit\r\nDTSTART:20261210T140000Z\r\n\
            ORGANIZER:mailto:host@example.com\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
        )
        .unwrap()
        .events
        .remove(0);
        let drop_dir = dir.path().join("inbox");
        let bridge = FileCalendarBridge { drop_dir: drop_dir.clone() };
        event.rrule = Some("FREQ=WEEKLY\r\nATTACH:file:///unexpected".into());
        let mut handoff = CalendarHandoff { account: AccountId::new(), event, action: CalendarAction::Cancel };
        assert_eq!(bridge.deliver(&handoff), Err(ErrorCode::InvalidInput { field: InputField::Calendar }));
        assert!(!drop_dir.exists());
        handoff.event.rrule = Some("FREQ=WEEKLY;BYDAY=TH".into());
        bridge.deliver_with_approval(&handoff, false).unwrap();
        let published = fs::read_dir(drop_dir).unwrap().next().unwrap().unwrap().path();
        let record: serde_json::Value =
            serde_json::from_slice(&fs::read(published.join("handoff.json")).unwrap()).unwrap();
        assert_eq!(record["pending_approval"], false);
        let ics = fs::read(published.join("event.ics")).unwrap();
        assert_eq!(parse_calendar(&ics).unwrap().method, Some(ItipMethod::Cancel));
    }

    #[tokio::test]
    async fn an_event_link_survives_reopen_and_only_applies_to_the_matching_invitation() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join(CALENDAR_BRIDGE_FILE),
            r#"{"mode":"http","base_url":"http://127.0.0.1:3000","deep_link_scheme":"vietcalendar-preview"}"#,
        )
        .unwrap();
        let open = || CalendarIntegration::load(dir.path(), &TrustAnchors::Platform).unwrap().unwrap();
        let bridge = open();
        let mut event = parse_calendar(b"BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:../not-a-path\r\nDTSTART:20261210T140000Z\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n")
            .unwrap().events.remove(0);
        let account = AccountId::new();
        assert_eq!(bridge.uri(account, &event).unwrap(), "vietcalendar-preview://");
        let CalendarMode::Http(config) = &bridge.config.mode else { panic!("expected HTTP config") };
        bridge
            .save_link(EventLink {
                key: config.key(account, &event),
                calendar_id: "primary".into(),
                event_id: "id-1".into(),
            })
            .unwrap();
        let reopened = open();
        assert_eq!(reopened.uri(account, &event).unwrap(), "vietcalendar-preview://event/id-1");
        assert_eq!(reopened.uri(AccountId::new(), &event).unwrap(), "vietcalendar-preview://");
        event.uid = "different-uid".into();
        assert_eq!(reopened.uri(account, &event).unwrap(), "vietcalendar-preview://");
    }
}
