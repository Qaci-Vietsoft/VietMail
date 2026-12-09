//! Automatic replies (out of office): the settings and their Sieve script (`vacation`
//! RFC 5230, `date` RFC 5260, `relational` RFC 5231), installed as its own script
//! [`VACATION_SCRIPT_NAME`] that the active script includes, beside the rules script.

use serde::{Deserialize, Serialize};
use vietmail_core_types::{ErrorCode, InputField, UtcTimestamp};

/// Name of the script holding VietMail's automatic reply.
pub const VACATION_SCRIPT_NAME: &str = "vietmail-vacation";
/// Vietnam time, in which the start and end days are counted.
const ZONE: &str = "+0700";
const ICT_OFFSET_MS: i64 = 7 * 3_600_000;
/// Longest subject and message accepted.
const MAX_SUBJECT: usize = 200;
const MAX_BODY: usize = 8_000;

/// The automatic reply of an account.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutoReply {
    pub enabled: bool,
    pub subject: String,
    pub body: String,
    /// First day replies go out (its Vietnam date); `None`: from now.
    #[serde(default)]
    pub start_at: Option<UtcTimestamp>,
    /// Last day replies go out (its Vietnam date, inclusive); `None`: until turned off.
    #[serde(default)]
    pub end_at: Option<UtcTimestamp>,
    /// Days before the same sender is answered again (at least 1).
    pub days: u32,
    /// Answer only senders of the organisation's domains.
    #[serde(default)]
    pub internal_only: bool,
}

fn date(at: UtcTimestamp) -> String {
    let c = at.saturating_add_millis(ICT_OFFSET_MS).to_civil();
    format!("{:04}-{:02}-{:02}", c.year, c.month, c.day)
}

/// A Sieve quoted string; control characters other than line breaks and tabs are refused.
fn quote(s: &str) -> Result<String, ErrorCode> {
    if s.chars().any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t')) {
        return Err(ErrorCode::InvalidInput { field: InputField::AutoReply });
    }
    let normalized = s.replace("\r\n", "\n").replace('\r', "\n").replace('\n', "\r\n");
    Ok(format!("\"{}\"", normalized.replace('\\', "\\\\").replace('"', "\\\"")))
}

/// The script for `reply`. `organization_domains` (lowercase) are needed for
/// `internal_only`. A disabled reply yields a script that does nothing, so the include stays
/// valid.
///
/// # Errors
/// `invalid_input { auto_reply }`: empty or oversized text, control characters, `days` of 0,
/// an end before the start, or `internal_only` without organisation domains.
pub fn compile_vacation(reply: &AutoReply, organization_domains: &[String]) -> Result<String, ErrorCode> {
    let invalid = ErrorCode::InvalidInput { field: InputField::AutoReply };
    if !reply.enabled {
        return Ok("# VietMail: automatic replies are off.\r\n".into());
    }
    if reply.body.trim().is_empty()
        || reply.body.chars().count() > MAX_BODY
        || reply.subject.chars().count() > MAX_SUBJECT
        || reply.days == 0
    {
        return Err(invalid);
    }
    if let (Some(start), Some(end)) = (reply.start_at, reply.end_at)
        && date(end) < date(start)
    {
        return Err(invalid);
    }
    let mut tests = Vec::new();
    if let Some(start) = reply.start_at {
        tests.push(format!("currentdate :zone \"{ZONE}\" :value \"ge\" \"date\" \"{}\"", date(start)));
    }
    if let Some(end) = reply.end_at {
        tests.push(format!("currentdate :zone \"{ZONE}\" :value \"le\" \"date\" \"{}\"", date(end)));
    }
    if reply.internal_only {
        let domains: Vec<String> = organization_domains.iter().map(|d| d.trim().to_ascii_lowercase()).filter(|d| !d.is_empty()).collect();
        if domains.is_empty() {
            return Err(invalid);
        }
        let exact = domains.iter().map(|d| quote(d)).collect::<Result<Vec<_>, _>>()?.join(", ");
        let subs = domains.iter().map(|d| quote(&format!("*.{d}"))).collect::<Result<Vec<_>, _>>()?.join(", ");
        tests.push(format!("anyof (address :domain :is \"from\" [{exact}], address :domain :matches \"from\" [{subs}])"));
    }
    let mut require = vec!["\"vacation\""];
    if reply.start_at.is_some() || reply.end_at.is_some() {
        require.extend(["\"date\"", "\"relational\""]);
    }
    let subject = if reply.subject.trim().is_empty() { String::new() } else { format!(":subject {} ", quote(&reply.subject)?) };
    let action = format!("vacation :days {} {subject}{};", reply.days, quote(&reply.body)?);
    let mut out = format!("# VietMail: automatic replies (generated; change them in VietMail).\r\nrequire [{}];\r\n", require.join(", "));
    if tests.is_empty() {
        out.push_str(&action);
    } else {
        out.push_str(&format!("if allof ({}) {{\r\n    {action}\r\n}}", tests.join(",\r\n          ")));
    }
    out.push_str("\r\n");
    Ok(out)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn reply() -> AutoReply {
        AutoReply {
            enabled: true,
            subject: "Nghỉ phép".into(),
            body: "Tôi nghỉ phép đến 25/12.\nViệc gấp xin gọi \"chị Bình\".".into(),
            // 2026-12-20 00:00 and 2026-12-25 23:00, Vietnam time.
            start_at: Some(UtcTimestamp::from_millis(1_797_699_600_000)),
            end_at: Some(UtcTimestamp::from_millis(1_798_214_400_000)),
            days: 1,
            internal_only: true,
        }
    }

    /// multi-account › Bật lịch trả lời tự động nghỉ phép trên tài khoản Stalwart.
    #[test]
    fn a_dated_internal_only_reply_becomes_one_vacation_script() {
        let script = compile_vacation(&reply(), &["company.example".into()]).unwrap();
        assert_eq!(
            script,
            "# VietMail: automatic replies (generated; change them in VietMail).\r\n\
             require [\"vacation\", \"date\", \"relational\"];\r\n\
             if allof (currentdate :zone \"+0700\" :value \"ge\" \"date\" \"2026-12-20\",\r\n          \
             currentdate :zone \"+0700\" :value \"le\" \"date\" \"2026-12-25\",\r\n          \
             anyof (address :domain :is \"from\" [\"company.example\"], address :domain :matches \"from\" [\"*.company.example\"])) {\r\n    \
             vacation :days 1 :subject \"Nghỉ phép\" \"Tôi nghỉ phép đến 25/12.\r\nViệc gấp xin gọi \\\"chị Bình\\\".\";\r\n}\r\n"
        );
    }

    #[test]
    fn bad_settings_are_refused_and_off_is_a_no_op() {
        let invalid = Err(ErrorCode::InvalidInput { field: InputField::AutoReply });
        assert_eq!(compile_vacation(&reply(), &[]), invalid);
        assert_eq!(compile_vacation(&AutoReply { days: 0, ..reply() }, &["c.example".into()]), invalid);
        assert_eq!(compile_vacation(&AutoReply { body: "a\u{0}b".into(), ..reply() }, &["c.example".into()]), invalid);
        let swapped = AutoReply { start_at: reply().end_at, end_at: reply().start_at, ..reply() };
        assert_eq!(compile_vacation(&swapped, &["c.example".into()]), invalid);
        let off = compile_vacation(&AutoReply { enabled: false, ..reply() }, &[]).unwrap();
        assert!(!off.contains("vacation :"), "{off}");
        let plain = AutoReply { start_at: None, end_at: None, internal_only: false, subject: String::new(), ..reply() };
        let script = compile_vacation(&plain, &[]).unwrap();
        assert!(script.contains("require [\"vacation\"];\r\nvacation :days 1 \"Tôi"), "{script}");
    }
}
