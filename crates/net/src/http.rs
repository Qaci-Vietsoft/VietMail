//! HTTPS for JMAP and OAuth: reqwest over the same rustls configuration as mail connections,
//! `https://` only, no redirects (a JMAP or token endpoint never needs one, and following them
//! could forward an `Authorization` header elsewhere), bounded response bodies.

use std::time::Duration;

use reqwest::Method;
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE, HeaderValue, SET_COOKIE};
use vietmail_core_types::{ErrorCode, LimitKind, Protocol};
use vietmail_ports::SecretString;
use zeroize::Zeroizing;

use crate::tls::{self, TrustAnchors};

/// Largest response body read into memory (a JMAP response or token reply; blobs use
/// [`HttpClient::get`] with their own bound).
pub const MAX_BODY: usize = 64 * 1024 * 1024;

const MAX_REMOTE_IMAGE: usize = 5 * 1024 * 1024;

fn valid_image(mime: &str, body: &[u8]) -> bool {
    use imagesize::ImageType;
    let expected = match imagesize::image_type(body) {
        Ok(ImageType::Png) => "image/png",
        Ok(ImageType::Jpeg) => "image/jpeg",
        Ok(ImageType::Gif) => "image/gif",
        Ok(ImageType::Webp) => "image/webp",
        _ => return false,
    };
    mime.split(';').next().is_some_and(|v| v.trim().eq_ignore_ascii_case(expected))
}

/// Fetch a single reading-pane image without credentials, cookies, referrer or redirects, and
/// only from a public address: a literal private or local IP is refused, and a name is resolved
/// to its public addresses only ([`crate::public_ip`]). No proxy, so that check is the one that
/// counts. Failure leaves the caller's alternative text in place.
pub async fn remote_image(url: &str) -> Option<Vec<u8>> {
    let timeout = Duration::from_secs(10);
    let url = url::Url::parse(url).ok()?;
    if !remote_image_url_allowed(&url) {
        return None;
    }
    let config = tls::client_config(&TrustAnchors::Platform, &[b"h2", b"http/1.1"]).ok()?;
    let client = reqwest::Client::builder()
        .tls_backend_preconfigured((*config).clone())
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .referer(false)
        .no_proxy()
        .dns_resolver(crate::public_ip::PublicOnly)
        .connect_timeout(timeout)
        .read_timeout(timeout)
        .build()
        .ok()?;
    let response = client.get(url).timeout(timeout).send().await.ok()?;
    if !response.status().is_success() {
        return None;
    }
    let mime = response.headers().get(CONTENT_TYPE)?.clone();
    let body = HttpClient::read(response, MAX_REMOTE_IMAGE).await.ok()?.body;
    valid_image(mime.to_str().ok()?, &body).then_some(body)
}

/// `https://`, no user name or password, and not a literal private or local address.
fn remote_image_url_allowed(url: &url::Url) -> bool {
    let public = match url.host() {
        Some(url::Host::Ipv4(ip)) => crate::public_ip::is_public(ip.into()),
        Some(url::Host::Ipv6(ip)) => crate::public_ip::is_public(ip.into()),
        Some(url::Host::Domain(_)) => true,
        None => false,
    };
    url.scheme() == "https" && url.username().is_empty() && url.password().is_none() && public
}

/// A response.
#[derive(Debug)]
pub struct HttpResponse {
    pub status: u16,
    pub body: Vec<u8>,
}

/// Whether a URL uses plain HTTP to a literal loopback IP.
#[must_use]
pub fn is_loopback_http(url: &url::Url) -> bool {
    url.scheme() == "http" && match url.host() {
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        _ => false,
    }
}

/// The shared HTTPS client.
#[derive(Debug, Clone)]
pub struct HttpClient {
    inner: reqwest::Client,
    loopback_http: bool,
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
        Self::build(anchors, timeout, false)
    }

    /// Enables plain HTTP to numeric loopback addresses for local development.
    ///
    /// # Errors
    /// As [`Self::new`].
    pub fn with_loopback_http(anchors: &TrustAnchors, timeout: Duration) -> Result<Self, ErrorCode> {
        Self::build(anchors, timeout, true)
    }

    fn build(anchors: &TrustAnchors, timeout: Duration, loopback_http: bool) -> Result<Self, ErrorCode> {
        let config = tls::client_config(anchors, &[b"h2", b"http/1.1"])?;
        let inner = reqwest::Client::builder()
            .tls_backend_preconfigured((*config).clone())
            .https_only(!loopback_http)
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(timeout)
            .read_timeout(timeout);
        let inner = if loopback_http { inner.no_proxy() } else { inner }.build().map_err(|e| map_error(&e))?;
        Ok(Self { inner, loopback_http })
    }

    fn checked_url(&self, url: &str) -> Result<url::Url, ErrorCode> {
        let bad = || ErrorCode::InvalidInput { field: vietmail_core_types::InputField::Url };
        let url = url::Url::parse(url).map_err(|_| bad())?;
        if url.scheme() == "https" || (self.loopback_http && is_loopback_http(&url)) {
            Ok(url)
        } else {
            Err(bad())
        }
    }

    /// `POST` with a body.
    ///
    /// # Errors
    /// Transport errors, `limit_exceeded { server_response }` for an oversized reply.
    pub async fn post(&self, url: &str, auth: &Auth<'_>, content_type: &'static str, body: Vec<u8>) -> Result<HttpResponse, ErrorCode> {
        let resp = self.send_body(Method::POST, url, auth, content_type, body).await?;
        Self::read(resp, MAX_BODY).await
    }

    /// `PUT` with a body.
    ///
    /// # Errors
    /// As [`Self::post`].
    pub async fn put(&self, url: &str, auth: &Auth<'_>, content_type: &'static str, body: Vec<u8>) -> Result<HttpResponse, ErrorCode> {
        let resp = self.send_body(Method::PUT, url, auth, content_type, body).await?;
        Self::read(resp, MAX_BODY).await
    }

    /// Posts a JSON login and extracts only the named session cookie from a successful response.
    /// The cookie is returned as a secret. The client neither stores nor sends cookies.
    ///
    /// # Errors
    /// As [`Self::post`].
    pub async fn post_json_for_cookie(
        &self, url: &str, body: &[u8], cookie_name: &str,
    ) -> Result<(HttpResponse, Option<SecretString>), ErrorCode> {
        let resp = self.send_body(Method::POST, url, &Auth::None, "application/json", body.to_vec()).await?;
        let mut cookie = None;
        if resp.status().is_success() {
            cookie = resp.headers().get_all(SET_COOKIE).iter().find_map(|header| {
                let pair = header.to_str().ok()?.split(';').next()?;
                let (name, value) = pair.split_once('=')?;
                (name.trim() == cookie_name && !value.trim().is_empty()).then(|| SecretString::new(value.trim().to_owned()))
            });
        }
        Ok((Self::read(resp, 1024 * 1024).await?, cookie))
    }

    async fn send_body(
        &self, method: Method, url: &str, auth: &Auth<'_>, content_type: &'static str, body: Vec<u8>,
    ) -> Result<reqwest::Response, ErrorCode> {
        let mut req = self.inner.request(method, self.checked_url(url)?).header(CONTENT_TYPE, content_type).body(body);
        if let Some(h) = header(auth)? {
            req = req.header(AUTHORIZATION, h);
        }
        req.send().await.map_err(|e| map_error(&e))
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
        let mut req = self.inner.get(self.checked_url(url)?);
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
        let mut req = self.inner.get(self.checked_url(url)?).header("Accept", "text/event-stream").timeout(Duration::from_secs(24 * 3600));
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

#[cfg(test)]
mod image_tests {
    use super::*;

    #[tokio::test]
    async fn rejects_oversize_even_without_content_length() {
        let response = reqwest::Response::from(http::Response::new(vec![0u8; MAX_REMOTE_IMAGE + 1]));
        assert!(matches!(HttpClient::read(response, MAX_REMOTE_IMAGE).await, Err(ErrorCode::LimitExceeded { .. })));
    }

    #[test]
    fn image_urls_must_be_public_https_without_credentials() {
        let ok = |u: &str| remote_image_url_allowed(&url::Url::parse(u).unwrap());
        assert!(ok("https://cdn.shop.example/a.png"));
        assert!(ok("https://8.8.8.8/a.png"));
        for bad in [
            "http://cdn.shop.example/a.png",
            "https://user:pw@cdn.shop.example/a.png",
            "https://127.0.0.1/a.png",
            "https://192.168.1.1/a.png",
            "https://169.254.169.254/latest/meta-data",
            "https://[::1]/a.png",
            "https://[::ffff:10.0.0.1]/a.png",
            "file:///C:/a.png",
        ] {
            assert!(!ok(bad), "{bad}");
        }
    }

    #[test]
    fn image_header_must_match_raster_magic() {
        assert!(valid_image("image/gif; charset=binary", b"GIF89a\x01\0\x01\0\0\0\0"));
        assert!(!valid_image("image/png", b"GIF89a\x01\0\x01\0\0\0\0"));
        assert!(!valid_image("image/svg+xml", b"<svg/>"));
        assert!(!valid_image("image/png", b"<svg/>"));
        assert!(!valid_image("text/html", b"<html>"));
    }
}
