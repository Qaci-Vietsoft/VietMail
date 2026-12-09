//! Meeting invitations (iCalendar RFC 5545 / iTIP RFC 5546 / iMIP RFC 6047) and the VietSoft
//! Suite applications attachments open in (suite-integrations spec).
//!
//! Values only: the parser and the reply writer live in `vietmail-model::ical`.

use serde::{Deserialize, Serialize};

use crate::{EmailAddress, UtcTimestamp};

/// The iTIP method of a calendar object.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "method", rename_all = "snake_case")]
pub enum ItipMethod {
    /// An invitation (or an update of one).
    Request,
    /// The organiser cancelled the meeting.
    Cancel,
    /// An attendee's answer.
    Reply,
    /// A published event, no answer expected.
    Publish,
    /// Any other method (`ADD`, `COUNTER`, …), kept by name.
    Other { name: String },
}

/// A date-time as written, and the instant when it can be resolved.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CalendarTime {
    pub year: i64,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
    /// `VALUE=DATE`: an all-day date (no time, no zone).
    pub date_only: bool,
    /// The `TZID` parameter, as written.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tzid: Option<String>,
    /// The instant: for UTC (`Z`) times and zones the parser could resolve. `None` for floating
    /// and all-day times and unknown zones (the local fields still say what the sender wrote).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub utc: Option<UtcTimestamp>,
}

/// An attendee's participation status (`PARTSTAT`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PartStat {
    NeedsAction,
    Accepted,
    Declined,
    Tentative,
    Delegated,
}

/// The user's answer to an invitation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RsvpResponse {
    Accepted,
    Declined,
    Tentative,
}

impl RsvpResponse {
    /// The `PARTSTAT` this answer sets.
    #[must_use]
    pub const fn partstat(self) -> PartStat {
        match self {
            Self::Accepted => PartStat::Accepted,
            Self::Declined => PartStat::Declined,
            Self::Tentative => PartStat::Tentative,
        }
    }
}

/// A person invited to an event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attendee {
    pub address: EmailAddress,
    pub partstat: PartStat,
    /// The organiser asked for an answer (`RSVP=TRUE`).
    pub rsvp: bool,
}

/// One event (`VEVENT`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CalendarEvent {
    pub uid: String,
    pub sequence: u32,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub start: CalendarTime,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end: Option<CalendarTime>,
    /// The recurrence rule, as written (`FREQ=WEEKLY;BYDAY=MO`): shown, not expanded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rrule: Option<String>,
    /// `RECURRENCE-ID`: this object is one occurrence of a series.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recurrence_id: Option<CalendarTime>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub organizer: Option<EmailAddress>,
    #[serde(default)]
    pub attendees: Vec<Attendee>,
}

/// A parsed calendar object (`VCALENDAR`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Calendar {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<ItipMethod>,
    pub events: Vec<CalendarEvent>,
}

/// A VietSoft Suite application that opens office files.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SuiteApp {
    VietWord,
    VietCell,
    VietSlide,
    VietPdf,
}

impl SuiteApp {
    pub const ALL: [Self; 4] = [Self::VietWord, Self::VietCell, Self::VietSlide, Self::VietPdf];

    /// The product name.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::VietWord => "VietWord",
            Self::VietCell => "VietCell",
            Self::VietSlide => "VietSlide",
            Self::VietPdf => "VietPDF",
        }
    }
}

/// The Suite application for a file name: `.docx`/`.odt` → VietWord, `.xlsx`/`.ods` → VietCell,
/// `.pptx`/`.odp` → VietSlide, `.pdf` → VietPDF. Macro-enabled formats (`.docm`, …) and every
/// other extension have none.
#[must_use]
pub fn suite_app_for(name: &str) -> Option<SuiteApp> {
    let ext = name.trim_end_matches(['.', ' ']).rsplit_once('.')?.1.to_ascii_lowercase();
    match ext.as_str() {
        "docx" | "odt" => Some(SuiteApp::VietWord),
        "xlsx" | "ods" => Some(SuiteApp::VietCell),
        "pptx" | "odp" => Some(SuiteApp::VietSlide),
        "pdf" => Some(SuiteApp::VietPdf),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn office_files_map_to_their_suite_app_and_macro_formats_to_none() {
        assert_eq!(suite_app_for("hop_dong.DOCX"), Some(SuiteApp::VietWord));
        assert_eq!(suite_app_for("so_lieu.ods"), Some(SuiteApp::VietCell));
        assert_eq!(suite_app_for("bai_giang.pptx"), Some(SuiteApp::VietSlide));
        assert_eq!(suite_app_for("huong_dan.pdf"), Some(SuiteApp::VietPdf));
        for name in ["bao_cao.docm", "bang.xlsm", "trinh_chieu.pptm", "anh.png", "khong_duoi"] {
            assert_eq!(suite_app_for(name), None, "{name}");
        }
    }
}
