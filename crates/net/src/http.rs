//! HTTPS for JMAP and OAuth: reqwest over the same rustls configuration as mail connections,
//! `https://` only, no redirects (a JMAP or token endpoint never needs one, and following them
//! could forward an `Authorization` header elsewhere), bounded response bodies.

use std::time::Duration;

use reqwest::header::{AUTHORIZATION, CONTENT_TYPE, HeaderValue};
use vietmail_core_types::{ErrorCode, LimitKind, Protocol};
use zeroize::Zeroizing;

use crate::tls::{self, TrustAnchors};

/// Largest response body read into memory (a JMAP response or token reply; blobs use
/// [`HttpClient::get`] with their own bound).
pub const MAX_BODY: usize = 64 * 1024 * 1024;

/// A response.
#[derive(Debug)]
pub struct HttpResponse {
    pub status: u16,
    pub body: Vec<u8>,
}

/// The shared HTTPS client.
#[derive(Debug, Clone)]
pub struct HttpClient {
    inner: reqwest::Client,
}

/// How a request authenticates.
pub enum Auth<'a> {
    None,
    Bearer(&'a str),
    Basic { user: &'a str, password: &'a str },
}

fn header(auth: &Auth<'_>) -> Result<Option<HeaderValue>, ErrorCode> {
    use base64::Engine as _;
    let raw = match auth {
        Auth::None => return Ok(None),
        Auth::Bearer(t) => Zeroizing::new(format!("Bearer {t}")),
        Auth::Basic { user, password } => {
            let pair = Zeroizing::new(format!("{user}:{password}"));
            Zeroizing::new(format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(pair.as_bytes())))
        }
    };
    let mut v = HeaderValue::from_str(&raw).map_err(|_| ErrorCode::InvalidInput { field: vietmail_core_types::InputField::Account })?;
    v.set_sensitive(true);
    Ok(Some(v))
}

/// Maps a client error: TLS failures keep their kind; everything else is the network.
pub(crate) fn map_error(e: &reqwest::Error) -> ErrorCode {
    tls::tls_error_in_chain(e).unwrap_or(ErrorCode::NetworkUnavailable)
}

impl HttpClient {
    /// # Errors
    /// `tls_handshake_failed` when TLS cannot be configured, `network_unavailable` otherwise.
    pub fn new(anchors: &TrustAnchors, timeout: Duration) -> Result<Self, ErrorCode> {
        let config = tls::client_config(anchors, &[b"h2", b"http/1.1"])?;
        let inner = reqwest::Client::builder()
            .tls_backend_preconfigured((*config).clone())
            .https_only(true)
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(timeout)
            .read_timeout(timeout)
            .build()
            .map_err(|e| map_error(&e))?;
        Ok(Self { inner })
    }

    /// `POST` with a body.
    ///
    /// # Errors
    /// Transport errors, `limit_exceeded { server_response }` for an oversized reply.
    pub async fn post(&self, url: &str, auth: &Auth<'_>, content_type: &'static str, body: Vec<u8>) -> Result<HttpResponse, ErrorCode> {
        let mut req = self.inner.post(url).header(CONTENT_TYPE, content_type).body(body);
        if let Some(h) = header(auth)? {
            req = req.header(AUTHORIZATION, h);
        }
        Self::read(req.send().await.map_err(|e| map_error(&e))?, MAX_BODY).await
    }

    /// `POST application/x-www-form-urlencoded` (OAuth token endpoint).
    ///
    /// # Errors
    /// As [`HttpClient::post`].
    pub async fn post_form(&self, url: &str, form: &[(&str, &str)]) -> Result<HttpResponse, ErrorCode> {
        let body = url::form_urlencoded::Serializer::new(String::new()).extend_pairs(form).finish();
        let body = Zeroizing::new(body);
        self.post(url, &Auth::None, "application/x-www-form-urlencoded", body.as_bytes().to_vec()).await
    }

    /// `GET`, reading at most `max` bytes.
    ///
    /// # Errors
    /// As [`HttpClient::post`].
    pub async fn get(&self, url: &str, auth: &Auth<'_>, max: usize) -> Result<HttpResponse, ErrorCode> {
        let mut req = self.inner.get(url);
        if let Some(h) = header(auth)? {
            req = req.header(AUTHORIZATION, h);
        }
        Self::read(req.send().await.map_err(|e| map_error(&e))?, max).await
    }

    /// Opens a streaming `GET` (EventSource); the caller reads chunks.
    ///
    /// # Errors
    /// Transport errors; `server_rejected { http }` for a non-2xx status.
    pub async fn open_stream(&self, url: &str, auth: &Auth<'_>) -> Result<reqwest::Response, ErrorCode> {
        let mut req = self.inner.get(url).header("Accept", "text/event-stream").timeout(Duration::from_secs(24 * 3600));
        if let Some(h) = header(auth)? {
            req = req.header(AUTHORIZATION, h);
        }
        let resp = req.send().await.map_err(|e| map_error(&e))?;
        if !resp.status().is_success() {
            return Err(ErrorCode::ServerRejected { protocol: Protocol::Http });
        }
        Ok(resp)
    }

    pub(crate) async fn read(mut resp: reqwest::Response, max: usize) -> Result<HttpResponse, ErrorCode> {
        let status = resp.status().as_u16();
        let too_big = ErrorCode::LimitExceeded { limit: LimitKind::ServerResponse };
        if resp.content_length().is_some_and(|n| n > max as u64) {
            return Err(too_big);
        }
        let mut body = Vec::new();
        while let Some(chunk) = resp.chunk().await.map_err(|e| map_error(&e))? {
            if body.len().saturating_add(chunk.len()) > max {
                return Err(too_big);
            }
            body.extend_from_slice(&chunk);
        }
        Ok(HttpResponse { status, body })
    }
}

/// RFC 8058 one-click unsubscribe over the shared client: `https://` only, no redirect, no
/// cookie store (the client has none) and no `Authorization` header.
#[async_trait::async_trait]
impl vietmail_ports::UnsubscribeClient for HttpClient {
    async fn one_click(&self, url: &str) -> Result<(), ErrorCode> {
        if !url.get(..8).is_some_and(|scheme| scheme.eq_ignore_ascii_case("https://")) {
            return Err(ErrorCode::InvalidInput { field: vietmail_core_types::InputField::Url });
        }
        let body = b"List-Unsubscribe=One-Click".to_vec();
        let resp = self.post(url, &Auth::None, "application/x-www-form-urlencoded", body).await?;
        if (200..300).contains(&resp.status) {
            Ok(())
        } else {
            Err(ErrorCode::ServerRejected { protocol: Protocol::Http })
        }
    }
}
