//! RFC 8058 one-click unsubscribe against an in-process HTTPS server.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

mod support;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use support::{HttpRequest, Pki, listen, serve_https};
use vietmail_core_types::{ErrorCode, InputField, Protocol};
use vietmail_net::http::HttpClient;
use vietmail_ports::UnsubscribeClient;

const T: Duration = Duration::from_secs(10);

/// spam-phishing-defense › Hủy đăng ký bản tin bằng RFC 8058 One-Click (the request itself).
#[tokio::test]
async fn one_click_sends_exactly_one_bare_form_post_over_https() {
    let pki = Pki::new();
    let (listener, port) = listen().await;
    let seen = Arc::new(Mutex::new(Vec::<HttpRequest>::new()));
    let s = seen.clone();
    serve_https(listener, pki.acceptor(&[b"http/1.1"]), move |req: HttpRequest| {
        let status = if req.path == "/moved" { 302 } else if req.path == "/gone" { 410 } else { 200 };
        s.lock().unwrap().push(req);
        (status, String::new())
    });
    let http = HttpClient::new(&pki.trust(), T).unwrap();

    http.one_click(&format!("https://localhost:{port}/unsub/123")).await.unwrap();
    {
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 1);
        let req = &seen[0];
        assert_eq!((req.method.as_str(), req.path.as_str()), ("POST", "/unsub/123"));
        assert_eq!(req.body, b"List-Unsubscribe=One-Click");
        assert_eq!(req.header("content-type"), Some("application/x-www-form-urlencoded"));
        assert_eq!(req.header("cookie"), None);
        assert_eq!(req.header("authorization"), None);
    }

    // A redirect is not followed and counts as a refusal; a 4xx is a refusal.
    let rejected = Err(ErrorCode::ServerRejected { protocol: Protocol::Http });
    assert_eq!(http.one_click(&format!("https://localhost:{port}/moved")).await, rejected);
    assert_eq!(http.one_click(&format!("https://localhost:{port}/gone")).await, rejected);
    assert_eq!(seen.lock().unwrap().len(), 3, "one request per call, no follow-up");

    // Never downgraded to plain HTTP: refused before any connection.
    assert_eq!(
        http.one_click(&format!("http://localhost:{port}/unsub/123")).await,
        Err(ErrorCode::InvalidInput { field: InputField::Url })
    );
    assert_eq!(seen.lock().unwrap().len(), 3);
}
