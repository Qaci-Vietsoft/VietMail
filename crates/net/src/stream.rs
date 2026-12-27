//! A mail-protocol connection: implicit TLS, or plaintext only until STARTTLS succeeds.
//!
//! The no-downgrade rule is structural: [`Conn::send`] refuses to write anything while the
//! connection is still plaintext; only [`Conn::send_before_tls`] may, and the clients use it for
//! `CAPABILITY`/`EHLO`/`STARTTLS` alone. Credentials and messages can therefore never leave in
//! clear text, whatever the server answers.

use std::sync::Arc;
use std::time::Duration;

use rustls::ClientConfig;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_rustls::client::TlsStream;
use vietmail_core_types::ErrorCode;

use crate::tls;

/// How a service secures its connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Security {
    /// TLS from the first byte (IMAPS 993, submissions 465).
    ImplicitTls,
    /// Plaintext greeting, then mandatory STARTTLS (IMAP 143, submission 587, ManageSieve 4190).
    StartTls,
}

/// Where a service lives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    pub host: String,
    pub port: u16,
    pub security: Security,
}

enum Inner {
    Plain(TcpStream),
    Tls(Box<TlsStream<TcpStream>>),
    /// Transient state while upgrading; any use fails.
    Gone,
}

/// One connection.
pub struct Conn {
    inner: Inner,
    timeout: Duration,
}

impl std::fmt::Debug for Conn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Conn").field("tls", &self.is_tls()).finish()
    }
}

/// How much [`Conn::send`] writes under one timeout.
const WRITE_PART: usize = 16 * 1024;

fn net_err(_: std::io::Error) -> ErrorCode {
    ErrorCode::NetworkUnavailable
}

impl Conn {
    /// Connects; with [`Security::ImplicitTls`] the TLS handshake completes before returning.
    ///
    /// # Errors
    /// `network_unavailable`, `tls_handshake_failed`.
    pub async fn connect(endpoint: &Endpoint, config: Arc<ClientConfig>, timeout: Duration) -> Result<Self, ErrorCode> {
        let addr = (endpoint.host.as_str(), endpoint.port);
        let tcp = tokio::time::timeout(timeout, TcpStream::connect(addr))
            .await
            .map_err(|_| ErrorCode::NetworkUnavailable)?
            .map_err(net_err)?;
        let _ = tcp.set_nodelay(true);
        let inner = match endpoint.security {
            Security::ImplicitTls => Inner::Tls(Box::new(
                tokio::time::timeout(timeout, tls::wrap(config, &endpoint.host, tcp))
                    .await
                    .map_err(|_| ErrorCode::NetworkUnavailable)??,
            )),
            Security::StartTls => Inner::Plain(tcp),
        };
        Ok(Self { inner, timeout })
    }

    #[must_use]
    pub const fn is_tls(&self) -> bool {
        matches!(self.inner, Inner::Tls(_))
    }

    /// Upgrades a plaintext connection after the server accepted STARTTLS.
    ///
    /// # Errors
    /// `tls_handshake_failed`; the connection is unusable afterwards.
    pub async fn upgrade(&mut self, config: Arc<ClientConfig>, host: &str) -> Result<(), ErrorCode> {
        match std::mem::replace(&mut self.inner, Inner::Gone) {
            Inner::Plain(tcp) => {
                let tls = tokio::time::timeout(self.timeout, tls::wrap(config, host, tcp))
                    .await
                    .map_err(|_| ErrorCode::NetworkUnavailable)??;
                self.inner = Inner::Tls(Box::new(tls));
                Ok(())
            }
            other => {
                self.inner = other;
                Err(ErrorCode::StarttlsRefused)
            }
        }
    }

    /// Writes over TLS. Refuses while the connection is plaintext. The timeout is for each part
    /// written, not the whole: a large message on a slow line takes as long as it needs, and only
    /// a connection that stops taking data fails.
    ///
    /// # Errors
    /// `starttls_refused` on a plaintext connection, `network_unavailable` on I/O failure.
    pub async fn send(&mut self, bytes: &[u8]) -> Result<(), ErrorCode> {
        let Inner::Tls(s) = &mut self.inner else { return Err(ErrorCode::StarttlsRefused) };
        for part in bytes.chunks(WRITE_PART) {
            let write = async {
                s.write_all(part).await?;
                s.flush().await
            };
            tokio::time::timeout(self.timeout, write).await.map_err(|_| ErrorCode::NetworkUnavailable)?.map_err(net_err)?;
        }
        Ok(())
    }

    /// Writes a pre-TLS negotiation command (`CAPABILITY`, `EHLO`, `STARTTLS`).
    ///
    /// # Errors
    /// `network_unavailable`.
    pub async fn send_before_tls(&mut self, bytes: &[u8]) -> Result<(), ErrorCode> {
        let fut = async {
            match &mut self.inner {
                Inner::Plain(s) => s.write_all(bytes).await.map_err(net_err),
                Inner::Tls(s) => s.write_all(bytes).await.map_err(net_err),
                Inner::Gone => Err(ErrorCode::NetworkUnavailable),
            }
        };
        tokio::time::timeout(self.timeout, fut).await.map_err(|_| ErrorCode::NetworkUnavailable)?
    }

    /// Reads what is available (waiting at most `wait`, or the connection's timeout).
    ///
    /// # Errors
    /// `network_unavailable` on timeout, EOF or I/O failure.
    pub async fn recv(&mut self, buf: &mut [u8]) -> Result<usize, ErrorCode> {
        let wait = self.timeout;
        self.recv_within(buf, wait).await?.ok_or(ErrorCode::NetworkUnavailable)
    }

    /// Reads what is available; `Ok(None)` when nothing arrived within `wait` (IDLE).
    ///
    /// # Errors
    /// `network_unavailable` on EOF or I/O failure.
    pub async fn recv_within(&mut self, buf: &mut [u8], wait: Duration) -> Result<Option<usize>, ErrorCode> {
        let fut = async {
            match &mut self.inner {
                Inner::Plain(s) => s.read(buf).await.map_err(net_err),
                Inner::Tls(s) => s.read(buf).await.map_err(net_err),
                Inner::Gone => Err(ErrorCode::NetworkUnavailable),
            }
        };
        match tokio::time::timeout(wait, fut).await {
            Err(_) => Ok(None),
            Ok(Ok(0)) => Err(ErrorCode::NetworkUnavailable),
            Ok(r) => r.map(Some),
        }
    }
}
