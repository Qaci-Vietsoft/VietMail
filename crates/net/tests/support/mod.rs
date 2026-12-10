//! In-process stand-in servers for the transport tests: a self-signed certificate for
//! `localhost`, TLS acceptors, and a scripted line server.
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use std::sync::{Arc, Mutex};

use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;
use vietmail_net::tls::TrustAnchors;

/// A certificate for `localhost` and its key.
pub struct Pki {
    pub cert: CertificateDer<'static>,
    key: Vec<u8>,
}

impl Pki {
    pub fn new() -> Self {
        let ck = rcgen::generate_simple_self_signed(vec!["localhost".to_owned()]).unwrap();
        Self { cert: ck.cert.der().clone(), key: ck.signing_key.serialize_der() }
    }

    /// What a client must trust to accept this server.
    pub fn trust(&self) -> TrustAnchors {
        TrustAnchors::Custom(vec![self.cert.clone()])
    }

    pub fn acceptor(&self, alpn: &[&[u8]]) -> TlsAcceptor {
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let mut config = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![self.cert.clone()], PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(self.key.clone())))
            .unwrap();
        config.alpn_protocols = alpn.iter().map(|p| p.to_vec()).collect();
        TlsAcceptor::from(Arc::new(config))
    }
}

pub async fn listen() -> (TcpListener, u16) {
    let l = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = l.local_addr().unwrap().port();
    (l, port)
}

/// Everything the server received, for "never sent in clear text" assertions.
#[derive(Clone, Default)]
pub struct Transcript(Arc<Mutex<Vec<u8>>>);

impl Transcript {
    pub fn push(&self, b: &[u8]) {
        self.0.lock().unwrap().extend_from_slice(b);
    }

    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
    }
}

/// Reads one CRLF line (without it); `None` at EOF.
pub async fn read_line<S: AsyncRead + Unpin>(s: &mut S, transcript: &Transcript) -> Option<String> {
    let mut line = Vec::new();
    let mut byte = [0_u8; 1];
    loop {
        match s.read(&mut byte).await {
            Ok(0) | Err(_) => return None,
            Ok(_) => {
                transcript.push(&byte);
                if byte[0] == b'\n' {
                    let text = String::from_utf8_lossy(&line).trim_end_matches('\r').to_owned();
                    return Some(text);
                }
                line.push(byte[0]);
            }
        }
    }
}

pub async fn write<S: AsyncWrite + Unpin>(s: &mut S, text: &str) {
    let _ = s.write_all(text.as_bytes()).await;
    let _ = s.flush().await;
}

/// One IMAP rule: when the command (after the tag) starts with `prefix`, send `untagged` then
/// `<tag> <tagged>`.
pub struct ImapRule {
    pub prefix: &'static str,
    pub untagged: String,
    pub tagged: &'static str,
}

pub fn rule(prefix: &'static str, untagged: &str, tagged: &'static str) -> ImapRule {
    ImapRule { prefix, untagged: untagged.to_owned(), tagged }
}

/// Serves IMAP commands from `rules` until the client leaves.
pub async fn serve_imap<S: AsyncRead + AsyncWrite + Unpin>(s: &mut S, rules: &[ImapRule], transcript: &Transcript) {
    while let Some(line) = read_line(s, transcript).await {
        let Some((tag, cmd)) = line.split_once(' ') else { continue };
        let reply = match rules.iter().find(|r| cmd.to_ascii_uppercase().starts_with(r.prefix)) {
            Some(r) => format!("{}{tag} {}\r\n", r.untagged, r.tagged),
            None => format!("{tag} BAD unexpected\r\n"),
        };
        write(s, &reply).await;
        if cmd.eq_ignore_ascii_case("LOGOUT") {
            return;
        }
    }
}

/// A minimal HTTP/1.1 request.
pub struct HttpRequest {
    pub method: String,
    pub path: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl HttpRequest {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }
}

pub async fn read_http<S: AsyncRead + Unpin>(s: &mut S) -> Option<HttpRequest> {
    let t = Transcript::default();
    let start = read_line(s, &t).await?;
    let mut parts = start.split(' ');
    let (method, path) = (parts.next()?.to_owned(), parts.next()?.to_owned());
    let mut headers = Vec::new();
    loop {
        let l = read_line(s, &t).await?;
        if l.is_empty() {
            break;
        }
        let (k, v) = l.split_once(':')?;
        headers.push((k.trim().to_owned(), v.trim().to_owned()));
    }
    let len: usize = headers.iter().find(|(k, _)| k.eq_ignore_ascii_case("content-length")).and_then(|(_, v)| v.parse().ok()).unwrap_or(0);
    let mut body = vec![0_u8; len];
    s.read_exact(&mut body).await.ok()?;
    Some(HttpRequest { method, path, headers, body })
}

pub async fn write_http<S: AsyncWrite + Unpin>(s: &mut S, status: u16, content_type: &str, body: &[u8]) {
    let head = format!("HTTP/1.1 {status} X\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\n\r\n", body.len());
    let _ = s.write_all(head.as_bytes()).await;
    let _ = s.write_all(body).await;
    let _ = s.flush().await;
}

/// Serves HTTPS (HTTP/1.1, keep-alive) with `handler` on every connection.
pub fn serve_https<F>(listener: TcpListener, acceptor: TlsAcceptor, handler: F)
where
    F: Fn(HttpRequest) -> (u16, String) + Send + Sync + 'static,
{
    let handler = Arc::new(handler);
    tokio::spawn(async move {
        while let Ok((tcp, _)) = listener.accept().await {
            let acceptor = acceptor.clone();
            let handler = handler.clone();
            tokio::spawn(async move {
                let Ok(mut tls) = acceptor.accept(tcp).await else { return };
                while let Some(req) = read_http(&mut tls).await {
                    let (status, body) = handler(req);
                    write_http(&mut tls, status, "application/json", body.as_bytes()).await;
                }
            });
        }
    });
}

/// Serves plain HTTP (HTTP/1.1, keep-alive) with `handler` on every connection: a local model
/// server (Ollama, LM Studio) on the loopback address.
pub fn serve_http<F>(listener: TcpListener, handler: F)
where
    F: Fn(HttpRequest) -> (u16, String) + Send + Sync + 'static,
{
    let handler = Arc::new(handler);
    tokio::spawn(async move {
        while let Ok((mut tcp, _)) = listener.accept().await {
            let handler = handler.clone();
            tokio::spawn(async move {
                while let Some(req) = read_http(&mut tcp).await {
                    let (status, body) = handler(req);
                    write_http(&mut tcp, status, "application/json", body.as_bytes()).await;
                }
            });
        }
    });
}
