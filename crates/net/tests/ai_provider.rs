//! ai-and-mcp › Pluggable AI Provider Architecture: the HTTP adapter against in-process stand-ins
//! of a BYOK cloud API (HTTPS) and of Ollama / LM Studio (plain HTTP on 127.0.0.1).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

mod support;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use support::{HttpRequest, Pki, listen, serve_http, serve_https};
use vietmail_core_types::{
    AI_DATA_BEGIN, AI_DATA_END, AiLanguage, AiProviderConfig, AiProviderKind, AiSmartReplyRequest, AiSummaryRequest,
    AiTranslationRequest, ErrorCode, InputField, Protocol,
};
use vietmail_net::ai::HttpAiProvider;
use vietmail_net::tls::TrustAnchors;
use vietmail_ports::{AiConnection, AiProvider, SecretString};

const T: Duration = Duration::from_secs(10);
const KEY: &str = "sk-test-KEY-123";

type Seen = Arc<Mutex<Vec<HttpRequest>>>;

fn conn(kind: AiProviderKind, endpoint: String, key: Option<&str>) -> AiConnection {
    AiConnection {
        config: AiProviderConfig { kind, endpoint, model: "model-x".into(), enabled: true },
        api_key: key.map(|k| SecretString::new(k.to_owned())),
    }
}

fn data(text: &str) -> String {
    format!("{AI_DATA_BEGIN}\n{text}\n{AI_DATA_END}")
}

fn body(req: &HttpRequest) -> Value {
    serde_json::from_slice(&req.body).unwrap()
}

/// A BYOK cloud API on `https://localhost`: answers per path, records every request.
async fn cloud_server(pki: &Pki) -> (u16, Seen) {
    let (listener, port) = listen().await;
    let seen: Seen = Arc::default();
    let s = seen.clone();
    serve_https(listener, pki.acceptor(&[b"http/1.1"]), move |req: HttpRequest| {
        let path = req.path.clone();
        let auth_ok =
            req.header("x-api-key") == Some(KEY) || req.header("authorization") == Some(&format!("Bearer {KEY}"));
        s.lock().unwrap().push(req);
        if path == "/moved/v1/messages" {
            return (302, String::new());
        }
        if !auth_ok {
            return (401, r#"{"error":"invalid key"}"#.into());
        }
        let text = r#"{"summary": "Nhóm chốt lịch họp thứ Năm.", "action_items": ["Gửi báo cáo trước thứ Tư"]}"#;
        match path.as_str() {
            "/v1/messages" => (200, json!({"content": [{"type": "text", "text": text}]}).to_string()),
            "/v1/chat/completions" | "/chat/completions" => (
                200,
                json!({"choices": [{"message": {"content": "{\"suggestions\": [\"Dạ vâng, em xác nhận ạ.\", \"Em xin phép vắng ạ.\", \"Thầy cho em hỏi giờ họp ạ?\", \"Thừa\"]}"}}]})
                    .to_string(),
            ),
            _ => (404, String::new()),
        }
    });
    (port, seen)
}

#[tokio::test]
async fn byok_claude_round_trip_sends_the_key_only_in_its_header_over_tls() {
    let pki = Pki::new();
    let (port, seen) = cloud_server(&pki).await;
    let ai = HttpAiProvider::new(&pki.trust(), T).unwrap();
    let c = conn(AiProviderKind::Claude, format!("https://localhost:{port}"), Some(KEY));
    let req = AiSummaryRequest { content: data("Thư 1: họp thứ Năm?"), language: AiLanguage::Vietnamese };
    let summary = ai.summarize(&c, &req).await.unwrap();
    assert_eq!(summary.summary, "Nhóm chốt lịch họp thứ Năm.");
    assert_eq!(summary.action_items, vec!["Gửi báo cáo trước thứ Tư".to_owned()]);

    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 1);
    let r = &seen[0];
    assert_eq!((r.method.as_str(), r.path.as_str()), ("POST", "/v1/messages"));
    assert_eq!(r.header("anthropic-version"), Some("2023-06-01"));
    assert_eq!(r.header("authorization"), None);
    let b = body(r);
    assert_eq!(b["model"], "model-x");
    let user = b["messages"][0]["content"].as_str().unwrap();
    assert!(user.starts_with(AI_DATA_BEGIN) && user.ends_with(AI_DATA_END));
    assert!(b["system"].as_str().unwrap().contains("untrusted data"));
    assert!(!String::from_utf8_lossy(&r.body).contains(KEY), "the key is never in the body");
}

#[tokio::test]
async fn byok_openai_smart_replies_are_capped_at_three() {
    let pki = Pki::new();
    let (port, seen) = cloud_server(&pki).await;
    let ai = HttpAiProvider::new(&pki.trust(), T).unwrap();
    let c = conn(AiProviderKind::OpenAi, format!("https://localhost:{port}/v1"), Some(KEY));
    let req = AiSmartReplyRequest {
        content: data("Em dự họp thứ Năm lúc 14h nhé?"),
        language: AiLanguage::Vietnamese,
        max_suggestions: 3,
    };
    let replies = ai.smart_replies(&c, &req).await.unwrap();
    assert_eq!(replies.suggestions.len(), 3);
    assert_eq!(replies.suggestions[0], "Dạ vâng, em xác nhận ạ.");
    let seen = seen.lock().unwrap();
    assert_eq!(seen[0].path, "/v1/chat/completions");
    assert_eq!(seen[0].header("authorization"), Some(format!("Bearer {KEY}").as_str()));
}

#[tokio::test]
async fn byok_deepseek_uses_openai_completions_over_tls_and_refuses_http() {
    let pki = Pki::new();
    let (port, seen) = cloud_server(&pki).await;
    let ai = HttpAiProvider::new(&pki.trust(), T).unwrap();
    let req = AiSmartReplyRequest {
        content: data("Em dự họp thứ Năm lúc 14h nhé?"),
        language: AiLanguage::Vietnamese,
        max_suggestions: 3,
    };

    let plain = conn(AiProviderKind::DeepSeek, format!("http://localhost:{port}"), Some(KEY));
    assert_eq!(ai.smart_replies(&plain, &req).await, Err(ErrorCode::InvalidInput { field: InputField::AiEndpoint }));
    assert!(seen.lock().unwrap().is_empty());

    let c = conn(AiProviderKind::DeepSeek, format!("https://localhost:{port}"), Some(KEY));
    let replies = ai.smart_replies(&c, &req).await.unwrap();
    assert_eq!(replies.suggestions.len(), 3);
    assert_eq!(replies.suggestions[0], "Dạ vâng, em xác nhận ạ.");

    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].path, "/chat/completions");
    assert_eq!(seen[0].header("authorization"), Some(format!("Bearer {KEY}").as_str()));
    let b = body(&seen[0]);
    assert_eq!(b["model"], "model-x");
    assert_eq!(b["max_tokens"], 512);
}

#[tokio::test]
async fn cloud_refusals_happen_before_any_request_or_are_mapped() {
    let pki = Pki::new();
    let (port, seen) = cloud_server(&pki).await;
    let ai = HttpAiProvider::new(&pki.trust(), T).unwrap();
    let req = AiSummaryRequest { content: data("x"), language: AiLanguage::Vietnamese };

    // Plain HTTP to a cloud provider: refused locally, nothing reaches the server.
    let plain = conn(AiProviderKind::Claude, format!("http://localhost:{port}"), Some(KEY));
    assert_eq!(ai.summarize(&plain, &req).await, Err(ErrorCode::InvalidInput { field: InputField::AiEndpoint }));
    // No key: refused locally.
    let keyless = conn(AiProviderKind::Claude, format!("https://localhost:{port}"), None);
    assert_eq!(ai.summarize(&keyless, &req).await, Err(ErrorCode::InvalidInput { field: InputField::AiApiKey }));
    assert!(seen.lock().unwrap().is_empty());

    // A refused key, and a redirect that is never followed.
    let wrong = conn(AiProviderKind::Claude, format!("https://localhost:{port}"), Some("sk-wrong"));
    assert_eq!(ai.summarize(&wrong, &req).await, Err(ErrorCode::InvalidInput { field: InputField::AiApiKey }));
    let moved = conn(AiProviderKind::Claude, format!("https://localhost:{port}/moved"), Some(KEY));
    assert_eq!(ai.summarize(&moved, &req).await, Err(ErrorCode::ServerRejected { protocol: Protocol::AiProvider }));
    assert_eq!(seen.lock().unwrap().len(), 2, "one request each, no follow-up");
}

#[tokio::test]
async fn ollama_on_loopback_http_round_trip() {
    let (listener, port) = listen().await;
    let seen: Seen = Arc::default();
    let s = seen.clone();
    serve_http(listener, move |req: HttpRequest| {
        s.lock().unwrap().push(req);
        (200, json!({"model": "model-x", "message": {"role": "assistant", "content": "Hello, see you on Thursday."}, "done": true}).to_string())
    });
    let ai = HttpAiProvider::new(&TrustAnchors::Platform, T).unwrap();
    for host in ["127.0.0.1", "localhost"] {
        let c = conn(AiProviderKind::Ollama, format!("http://{host}:{port}"), None);
        let req = AiTranslationRequest { content: data("Hẹn gặp thứ Năm."), target: AiLanguage::English };
        assert_eq!(ai.translate(&c, &req).await.unwrap().text, "Hello, see you on Thursday.");
    }
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 2);
    let b = body(&seen[0]);
    assert_eq!((seen[0].path.as_str(), b["stream"].as_bool()), ("/api/chat", Some(false)));
    assert_eq!(b["messages"][0]["role"], "system");
    assert_eq!(seen[0].header("authorization"), None);
}

#[tokio::test]
async fn local_providers_never_leave_the_loopback_address() {
    let ai = HttpAiProvider::new(&TrustAnchors::Platform, T).unwrap();
    let req = AiTranslationRequest { content: data("x"), target: AiLanguage::English };
    for endpoint in ["http://192.168.1.20:11434", "http://ollama.example.com:11434", "https://lmstudio.example.com/v1"]
    {
        let c = conn(AiProviderKind::Ollama, endpoint.into(), None);
        assert_eq!(
            ai.translate(&c, &req).await,
            Err(ErrorCode::InvalidInput { field: InputField::AiEndpoint }),
            "{endpoint}"
        );
    }
}
