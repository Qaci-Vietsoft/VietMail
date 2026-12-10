//! The local launcher protocol, from OIDC discovery through /v1/me.
#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

#[path = "../../net/tests/support/mod.rs"]
mod support;

use std::collections::HashMap;
use std::ffi::OsString;
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use support::{listen, serve_http};
use vietmail_host::feco::{FecoError, FecoLaunchEnv, exchange_launch_code};
use vietmail_net::oauth::challenge_for;
use vietmail_net::tls::TrustAnchors;

fn config(base: &str) -> FecoLaunchEnv {
    FecoLaunchEnv::from_vars(|key| match key {
        "FECO_LAUNCH_CODE" => Some("launcher-secret".into()),
        "FECO_CLIENT_ID" => Some("registered-app".into()),
        "FECO_ISSUER_URL" | "FECO_SERVER_URL" => Some(base.into()),
        "FECO_APP_DATA_DIR" => Some("data/VietMail".into()),
        _ => None,
    })
    .unwrap()
    .unwrap()
}

#[test]
fn standalone_ignores_unrelated_launcher_variables_and_active_launch_requires_safe_urls() {
    assert!(
        FecoLaunchEnv::from_vars(|key| (key != "FECO_LAUNCH_CODE").then(|| OsString::from("invalid")))
            .unwrap()
            .is_none()
    );
    let invalid = FecoLaunchEnv::from_vars(|key| match key {
        "FECO_LAUNCH_CODE" | "FECO_CLIENT_ID" => Some("provided".into()),
        "FECO_ISSUER" => Some("http://example.com/".into()),
        _ => None,
    });
    assert_eq!(invalid.err(), Some(FecoError::Config { var: "FECO_ISSUER" }));
    assert_eq!(config("http://127.0.0.1:4/").app_data_dir.unwrap().to_str(), Some("data/VietMail"));
}

#[tokio::test]
async fn launcher_exchanges_the_code_with_pkce_and_reads_the_bearer_identity() {
    let (listener, port) = listen().await;
    let base = format!("http://127.0.0.1:{port}/prefix");
    let token = format!("{base}/token");
    let challenge = Arc::new(Mutex::new(String::new()));
    let stored = Arc::clone(&challenge);
    serve_http(listener, move |request| match (request.method.as_str(), request.path.as_str()) {
        ("GET", "/prefix/.well-known/openid-configuration") => (200, json!({"token_endpoint": token}).to_string()),
        ("POST", "/prefix/v1/launch-codes/exchange") => {
            let body: Value = serde_json::from_slice(&request.body).unwrap();
            assert_eq!(body["code"], "launcher-secret");
            assert_eq!(body["client_id"], "registered-app");
            assert_eq!(body["redirect_uri"], "http://127.0.0.1:47280/callback");
            assert_eq!(body["scope"], "openid offline_access profile");
            *stored.lock().unwrap() = body["code_challenge"].as_str().unwrap().to_owned();
            (200, r#"{"authorization_code":"from-feco"}"#.into())
        }
        ("POST", "/prefix/token") => {
            let form: HashMap<_, _> = url::form_urlencoded::parse(&request.body).into_owned().collect();
            assert_eq!(form["grant_type"], "authorization_code");
            assert_eq!(form["code"], "from-feco");
            assert_eq!(challenge_for(&form["code_verifier"]), *stored.lock().unwrap());
            (200, r#"{"access_token":"feco-access","expires_in":3600}"#.into())
        }
        ("GET", "/prefix/v1/me") => {
            assert_eq!(request.header("authorization"), Some("Bearer feco-access"));
            (200, r#"{"sub":"feco-user-42","name":"Nguyễn An","email_verified":true}"#.into())
        }
        _ => panic!("unexpected launcher request"),
    });
    let session = exchange_launch_code(config(&base), &TrustAnchors::Platform).await.unwrap();
    assert_eq!(session.identity.sub, "feco-user-42");
    assert_eq!(session.identity.name.as_deref(), Some("Nguyễn An"));
    assert_eq!(session.identity.email_verified, Some(true));
    assert_eq!(session.access_token().await.unwrap().as_str(), "feco-access");
}

#[tokio::test]
async fn launcher_maps_consent_invalid_code_and_network_failure() {
    for (status, response, expected) in [
        (403, r#"{"error":"consent_required"}"#, FecoError::ConsentRequired),
        (400, r#"{"error":"invalid_grant"}"#, FecoError::InvalidCode),
        (400, r#"{"error":"invalid_request"}"#, FecoError::Rejected { status: 400 }),
        (503, r#"{"error":"unavailable"}"#, FecoError::Rejected { status: 503 }),
    ] {
        let (listener, port) = listen().await;
        let base = format!("http://127.0.0.1:{port}/");
        let token = format!("{base}token");
        serve_http(listener, move |request| match request.path.as_str() {
            "/.well-known/openid-configuration" => (200, json!({"token_endpoint": token}).to_string()),
            "/v1/launch-codes/exchange" => (status, response.into()),
            _ => panic!("unexpected launcher request"),
        });
        assert_eq!(exchange_launch_code(config(&base), &TrustAnchors::Platform).await.err(), Some(expected));
    }

    let (listener, port) = listen().await;
    drop(listener);
    let error = exchange_launch_code(config(&format!("http://127.0.0.1:{port}/")), &TrustAnchors::Platform).await.err();
    assert!(matches!(error, Some(FecoError::Network(_))));
}
