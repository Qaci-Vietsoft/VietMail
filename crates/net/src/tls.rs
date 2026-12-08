//! TLS for every connection: rustls with the `ring` provider, verified by the operating
//! system's trust store (`rustls-platform-verifier`). There is no plaintext fallback anywhere
//! (email-messaging spec, Encrypted Transport Only).

use std::sync::Arc;

use rustls::pki_types::{CertificateDer, ServerName};
use rustls::{ClientConfig, RootCertStore};
use rustls_platform_verifier::BuilderVerifierExt;
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;
use vietmail_core_types::{ErrorCode, TlsFailureKind};

/// Whom to trust.
#[derive(Debug, Clone, Default)]
pub enum TrustAnchors {
    /// The OS certificate store (production).
    #[default]
    Platform,
    /// Exactly these roots (in-process stand-in servers, pinned enterprise CAs).
    Custom(Vec<CertificateDer<'static>>),
}

/// Builds a client configuration (TLS 1.2+ only, ring provider).
///
/// # Errors
/// `tls_handshake_failed { handshake_failed }` when the verifier cannot be set up.
pub fn client_config(anchors: &TrustAnchors, alpn: &[&[u8]]) -> Result<Arc<ClientConfig>, ErrorCode> {
    let fail = |_| ErrorCode::TlsHandshakeFailed { kind: TlsFailureKind::HandshakeFailed };
    // ring is the project's provider (no C/CMake toolchain, unlike aws-lc-rs); rustls marks it
    // deprecated only because it lacks post-quantum key exchange.
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let builder = ClientConfig::builder_with_provider(provider).with_safe_default_protocol_versions().map_err(fail)?;
    let mut config = match anchors {
        TrustAnchors::Platform => builder.with_platform_verifier().map_err(fail)?.with_no_client_auth(),
        TrustAnchors::Custom(roots) => {
            let mut store = RootCertStore::empty();
            for r in roots {
                store.add(r.clone()).map_err(fail)?;
            }
            builder.with_root_certificates(store).with_no_client_auth()
        }
    };
    config.alpn_protocols = alpn.iter().map(|p| p.to_vec()).collect();
    Ok(Arc::new(config))
}

fn failure_kind(e: &rustls::Error) -> TlsFailureKind {
    match e {
        rustls::Error::InvalidCertificate(_) => TlsFailureKind::InvalidCertificate,
        rustls::Error::PeerIncompatible(_) | rustls::Error::NoApplicationProtocol => TlsFailureKind::ProtocolDowngradeRefused,
        _ => TlsFailureKind::HandshakeFailed,
    }
}

/// Maps a rustls/IO failure during the handshake.
#[must_use]
pub fn handshake_error(e: &std::io::Error) -> ErrorCode {
    let kind = e.get_ref().and_then(|inner| inner.downcast_ref::<rustls::Error>()).map_or(TlsFailureKind::HandshakeFailed, failure_kind);
    ErrorCode::TlsHandshakeFailed { kind }
}

/// The TLS failure buried in an error's source chain (HTTP client errors), if any. I/O errors
/// are opened explicitly: `io::Error::source` skips the error it wraps.
#[must_use]
pub fn tls_error_in_chain(e: &(dyn std::error::Error + 'static)) -> Option<ErrorCode> {
    let mut cur = Some(e);
    let mut depth = 0;
    while let Some(err) = cur {
        depth += 1;
        if depth > 32 {
            break;
        }
        if let Some(re) = err.downcast_ref::<rustls::Error>() {
            return Some(ErrorCode::TlsHandshakeFailed { kind: failure_kind(re) });
        }
        cur = match err.downcast_ref::<std::io::Error>().and_then(std::io::Error::get_ref) {
            Some(inner) => Some(inner as &(dyn std::error::Error + 'static)),
            None => err.source(),
        };
    }
    None
}

/// Wraps a connected socket in TLS for `host`.
///
/// # Errors
/// `tls_handshake_failed` (certificate or handshake), `invalid_input` for an unusable host.
pub async fn wrap(config: Arc<ClientConfig>, host: &str, tcp: TcpStream) -> Result<TlsStream<TcpStream>, ErrorCode> {
    let name = ServerName::try_from(host.to_owned())
        .map_err(|_| ErrorCode::InvalidInput { field: vietmail_core_types::InputField::Account })?;
    TlsConnector::from(config).connect(name, tcp).await.map_err(|e| handshake_error(&e))
}
