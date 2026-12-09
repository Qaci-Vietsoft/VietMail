//! What a printed message holds (email-messaging › Safe Static Print Rendering).
//!
//! Plain data: the sanitised [`DisplayBlock`] tree the reading pane shows, plus the header
//! fields. Turning it into a static page is `vietmail_html_blocks::print_html`; handing it to
//! the OS is `ports::PrintService`.

use serde::{Deserialize, Serialize};

use crate::{DisplayBlock, EmailAddress, SafeFileName, UtcTimestamp};

/// One message, ready to print or export.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrintDocument {
    pub subject: String,
    pub from: Vec<EmailAddress>,
    pub to: Vec<EmailAddress>,
    pub cc: Vec<EmailAddress>,
    /// When the message was sent (`Date:`), else when it arrived.
    pub date: UtcTimestamp,
    /// Names of the attached files, sanitised (no bidi override can disguise an extension).
    pub attachments: Vec<SafeFileName>,
    /// The body exactly as the reading pane shows it: remote images stay blocked unless the
    /// user allowed them, and always in `Junk` or in a message with a decrypted part.
    pub blocks: Vec<DisplayBlock>,
}
