//! Local VietCalendar handoff through an installer-configured directory.

use std::fs::{self, File};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use vietmail_core_types::{AccountId, CalendarEvent, ErrorCode, RsvpResponse};
use vietmail_ports::{CalendarAction, CalendarBridge, CalendarHandoff, Clock, SystemClock};

/// Optional configuration in the VietMail data directory.
pub const CALENDAR_BRIDGE_FILE: &str = "calendar-bridge.json";

/// Writes a complete JSON and iCalendar pair before publishing it for consumption.
#[derive(Debug)]
pub struct FileCalendarBridge {
    drop_dir: PathBuf,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    drop_dir: PathBuf,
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
        let bytes = match fs::read(path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let Config { drop_dir } = serde_json::from_slice(&bytes).map_err(|_| ErrorCode::StorageCorrupted)?;
        if !drop_dir.is_absolute() {
            return Err(ErrorCode::StorageCorrupted);
        }
        Ok(Some(Self { drop_dir }))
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
    fn invalid_events_are_not_published_and_trusted_events_keep_their_approval() {
        let dir = tempfile::tempdir().unwrap();
        let mut event = parse_calendar(b"BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:unit\r\nDTSTART:20261210T140000Z\r\n\
            ORGANIZER:mailto:host@example.com\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n")
            .unwrap().events.remove(0);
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
}
