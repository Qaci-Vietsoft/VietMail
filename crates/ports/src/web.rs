//! Outgoing web requests made on the user's explicit behalf.

use async_trait::async_trait;
use vietmail_core_types::ErrorCode;

/// RFC 8058 one-click unsubscribe.
///
/// Contract for implementations: exactly one `POST` to the `https://` URL with the body
/// `List-Unsubscribe=One-Click` (`application/x-www-form-urlencoded`); no cookies, no
/// credentials, no redirect followed, no retry, never `http://`.
#[async_trait]
pub trait UnsubscribeClient: Send + Sync {
    /// # Errors
    /// Transport errors; `server_rejected { http }` for a non-2xx answer.
    async fn one_click(&self, url: &str) -> Result<(), ErrorCode>;
}
