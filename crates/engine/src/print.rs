//! Safe printing (email-messaging › Safe Static Print Rendering): the message is read exactly as
//! the reading pane reads it, so the print document inherits every display guard (no script,
//! remote images only when allowed, never in `Junk` nor next to decrypted content).

use vietmail_core_types::{AccountId, ErrorCode, MessageId, PrintDocument, RequiredCapability};
use vietmail_html_blocks::{PrintLabels, print_html};

use crate::api::CommandResult;
use crate::core::Core;

impl Core {
    pub(crate) async fn cmd_export_print(&self, account: AccountId, message: MessageId) -> Result<CommandResult, ErrorCode> {
        let view = match self.cmd_read_message(account, message).await? {
            CommandResult::Reading { view } => view,
            _ => return Err(ErrorCode::NotFound { entity: vietmail_core_types::EntityKind::Message }),
        };
        let record = self.message(account, message)?;
        let document = PrintDocument {
            subject: record.subject,
            from: record.from,
            to: record.to,
            cc: record.cc,
            date: record.sent_at.unwrap_or(record.received_at),
            attachments: view.attachments,
            blocks: view.blocks,
        };
        let html = print_html(&document, &PrintLabels::default(), self.config.utc_offset_minutes);
        Ok(CommandResult::Print { document: Box::new(document), html })
    }

    pub(crate) async fn cmd_print(&self, account: AccountId, message: MessageId) -> Result<CommandResult, ErrorCode> {
        let printer = self
            .print_service
            .clone()
            .ok_or(ErrorCode::CapabilityMissing { capability: RequiredCapability::PrintService })?;
        let result = self.cmd_export_print(account, message).await?;
        if let CommandResult::Print { document, html } = &result {
            self.blocking(|| printer.print(document, html))?;
        }
        Ok(result)
    }
}
