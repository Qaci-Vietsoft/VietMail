//! The local launcher protocol, from OIDC discovery through /v1/me.
#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

#[path = "../../net/tests/support/mod.rs"]
mod support;

use std::collections::HashMap;
use std::ffi::OsString;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use support::{listen, serve_http};
use vietmail_host::feco::{FecoError, FecoLaunchEnv, FecoSessionStatus, exchange_launch_code};
use vietmail_host::seed::MemorySecrets;
use vietmail_host::{Host, HostOptions};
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

fn launcher_vars(base: String) -> impl Fn(&str) -> Option<OsString> {
    move |key| match key {
        "FECO_LAUNCH_CODE" => Some("launcher-secret".into()),
        "FECO_CLIENT_ID" => Some("registered-app".into()),
        "FECO_ISSUER_URL" | "FECO_SERVER_URL" => Some(base.clone().into()),
        _ => None,
    }
}

async fn local_host(dir: &std::path::Path) -> Host {
    Host::open_without_feco(HostOptions {
        data_dir: dir.to_owned(),
        secrets: Arc::new(MemorySecrets::default()),
        crypto: None,
        trust: TrustAnchors::Platform,
        background: false,
        spell_checker: None,
    })
    .await
    .unwrap()
}

/// The desktop opens the mailbox without the network, then signs in: the launch code is
/// exchanged once, however many times the sign-in is asked for.
#[tokio::test(flavor = "multi_thread")]
async fn a_host_opened_without_feco_signs_in_later_exactly_once() {
    let (listener, port) = listen().await;
    let base = format!("http://127.0.0.1:{port}/");
    let token = format!("{base}token");
    let exchanges = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&exchanges);
    serve_http(listener, move |request| match request.path.as_str() {
        "/.well-known/openid-configuration" => (200, json!({"token_endpoint": token}).to_string()),
        "/v1/launch-codes/exchange" => {
            counted.fetch_add(1, Ordering::SeqCst);
            (200, r#"{"authorization_code":"from-feco"}"#.into())
        }
        "/token" => (200, r#"{"access_token":"feco-access","expires_in":3600}"#.into()),
        "/v1/me" => (200, r#"{"sub":"feco-user-42","name":"Nguyễn An"}"#.into()),
        _ => panic!("unexpected launcher request"),
    });
    let dir = tempfile::tempdir().unwrap();
    let host = local_host(dir.path()).await;
    assert_eq!(host.feco_status(), FecoSessionStatus::Pending);
    assert!(matches!(host.feco_session(), Ok(None)));

    let (first, second) = tokio::join!(host.connect_feco_with(launcher_vars(base.clone())), host.connect_feco_with(launcher_vars(base)));
    let FecoSessionStatus::SignedIn(identity) = &first else { panic!("{first:?}") };
    assert_eq!((identity.sub.as_str(), identity.name.as_deref()), ("feco-user-42", Some("Nguyễn An")));
    assert_eq!(first, second);
    assert_eq!(host.feco_status(), first);
    assert_eq!(host.feco_session().unwrap().unwrap().identity.sub, "feco-user-42");
    assert_eq!(exchanges.load(Ordering::SeqCst), 1, "a launch code is single-use");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_deferred_sign_in_reports_standalone_and_failure_without_blocking_the_mailbox() {
    let dir = tempfile::tempdir().unwrap();
    let host = local_host(dir.path()).await;
    assert_eq!(host.connect_feco_with(|_| None).await, FecoSessionStatus::Standalone);

    let dir = tempfile::tempdir().unwrap();
    let host = local_host(dir.path()).await;
    let incomplete = |key: &str| (key == "FECO_LAUNCH_CODE").then(|| OsString::from("launcher-secret"));
    let status = host.connect_feco_with(incomplete).await;
    assert_eq!(status, FecoSessionStatus::Failed(FecoError::Config { var: "FECO_CLIENT_ID" }));
    assert_eq!(host.feco_session().err(), Some(&FecoError::Config { var: "FECO_CLIENT_ID" }));
    // The mailbox stays usable.
    assert!(host.engine().query(vietmail_engine::Query::Accounts).await.is_ok());
}

#[tokio::test]
async fn expired_launch_code_fetches_one_fresh_code_from_local_launcher_broker() {
    let (api_listener, api_port) = listen().await;
    let base = format!("http://127.0.0.1:{api_port}/");
    let token = format!("{base}token");
    serve_http(api_listener, move |request| match (request.method.as_str(), request.path.as_str()) {
        ("GET", "/.well-known/openid-configuration") => (200, json!({"token_endpoint": token}).to_string()),
        ("POST", "/v1/launch-codes/exchange") => {
            let body: Value = serde_json::from_slice(&request.body).unwrap();
            match body["code"].as_str() {
                Some("expired-code") => (400, r#"{"error":"invalid_grant"}"#.into()),
                Some("fresh-broker-code") => (200, r#"{"authorization_code":"from-fresh-code"}"#.into()),
                other => panic!("unexpected code: {other:?}"),
            }
        }
        ("POST", "/token") => (200, r#"{"access_token":"broker-access","expires_in":3600}"#.into()),
        ("GET", "/v1/me") => {
            assert_eq!(request.header("authorization"), Some("Bearer broker-access"));
            (200, r#"{"sub":"feco-user-99","name":"Trần Bình"}"#.into())
        }
        _ => panic!("unexpected server request: {} {}", request.method, request.path),
    });

    let (broker_listener, broker_port) = listen().await;
    let broker_url = format!("http://127.0.0.1:{broker_port}");
    serve_http(broker_listener, move |request| match (request.method.as_str(), request.path.as_str()) {
        ("POST", "/v1/launch-code") => {
            assert_eq!(request.header("authorization"), Some("Bearer broker-secret-123"));
            let body: Value = serde_json::from_slice(&request.body).unwrap();
            assert_eq!(body["client_id"], "registered-app");
            (200, r#"{"code":"fresh-broker-code","expires_in":60}"#.into())
        }
        _ => panic!("unexpected broker request: {} {}", request.method, request.path),
    });

    let env = FecoLaunchEnv::from_vars(|key| match key {
        "FECO_LAUNCH_CODE" => Some("expired-code".into()),
        "FECO_CLIENT_ID" => Some("registered-app".into()),
        "FECO_ISSUER_URL" | "FECO_SERVER_URL" => Some(base.clone().into()),
        "FECO_LAUNCHER_URL" => Some(broker_url.clone().into()),
        "FECO_LAUNCHER_SECRET" => Some("broker-secret-123".into()),
        _ => None,
    })
    .unwrap()
    .unwrap();

    let session = exchange_launch_code(env, &TrustAnchors::Platform).await.unwrap();
    assert_eq!(session.identity.sub, "feco-user-99");
    assert_eq!(session.identity.name.as_deref(), Some("Trần Bình"));

    let missing_secret = FecoLaunchEnv::from_vars(|key| match key {
        "FECO_LAUNCH_CODE" => Some("expired-code".into()),
        "FECO_CLIENT_ID" => Some("registered-app".into()),
        "FECO_ISSUER_URL" | "FECO_SERVER_URL" => Some(base.clone().into()),
        "FECO_LAUNCHER_URL" => Some(broker_url.clone().into()),
        _ => None,
    });
    assert_eq!(missing_secret.err(), Some(FecoError::Config { var: "FECO_LAUNCHER_SECRET" }));

    let bad_broker_url = FecoLaunchEnv::from_vars(|key| match key {
        "FECO_LAUNCH_CODE" => Some("expired-code".into()),
        "FECO_CLIENT_ID" => Some("registered-app".into()),
        "FECO_ISSUER_URL" | "FECO_SERVER_URL" => Some(base.clone().into()),
        "FECO_LAUNCHER_URL" => Some("http://example.com/".into()),
        "FECO_LAUNCHER_SECRET" => Some("broker-secret-123".into()),
        _ => None,
    });
    assert_eq!(bad_broker_url.err(), Some(FecoError::Config { var: "FECO_LAUNCHER_URL" }));
}
