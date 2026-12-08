//! OAuth token refresh and the JMAP backend against in-process HTTPS servers.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

mod support;

use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use support::{HttpRequest, Pki, listen, serve_https};
use vietmail_core_types::{
    AccountId, EmailAddress, ErrorCode, JmapEmailId, Keyword, RequiredCapability, ServerMailboxRef, ServerMessageRef,
    UtcTimestamp,
};
use vietmail_net::auth::{Credentials, TokenSource};
use vietmail_net::http::HttpClient;
use vietmail_net::jmap_backend::{JmapBackend, JmapConfig};
use vietmail_net::oauth::{OAuthProvider, RefreshingTokens, RotationHook};
use vietmail_ports::{
    ChangesOutcome, ChangesRequest, Clock, ConcurrencyGuard, MailBackend, OpOutcome, PushSignal, RemoteOp,
    RemoteSharedAccount, SubmitPhase, SubmitRequest, SyncCursor, SyncScope, SystemClock,
};
use zeroize::Zeroizing;

const T: Duration = Duration::from_secs(10);

struct FakeClock(AtomicI64);

impl Clock for FakeClock {
    fn now_utc(&self) -> UtcTimestamp {
        UtcTimestamp::from_millis(self.0.load(Ordering::SeqCst))
    }
    fn monotonic(&self) -> Duration {
        Duration::from_millis(u64::try_from(self.0.load(Ordering::SeqCst)).unwrap_or(0))
    }
}

/// multi-account › Tự động làm mới access token khi hết hạn.
#[tokio::test]
async fn expired_access_token_is_refreshed_transparently_until_revoked() {
    let pki = Pki::new();
    let (listener, port) = listen().await;
    let calls = Arc::new(AtomicUsize::new(0));
    let bodies = Arc::new(Mutex::new(Vec::<String>::new()));
    let (c, b) = (calls.clone(), bodies.clone());
    serve_https(listener, pki.acceptor(&[b"http/1.1"]), move |req: HttpRequest| {
        assert_eq!((req.method.as_str(), req.path.as_str()), ("POST", "/token"));
        b.lock().unwrap().push(String::from_utf8(req.body).unwrap());
        match c.fetch_add(1, Ordering::SeqCst) {
            0 => (200, r#"{"access_token":"at-1","refresh_token":"rt-2","expires_in":3600,"token_type":"Bearer"}"#.into()),
            _ => (400, r#"{"error":"invalid_grant","error_description":"Token has been revoked."}"#.into()),
        }
    });
    let provider = OAuthProvider {
        authorize_url: "https://localhost/auth".into(),
        token_url: format!("https://localhost:{port}/token"),
        client_id: "cid".into(),
        client_secret: None,
        scopes: vec!["https://mail.google.com/".into()],
    };
    let clock = Arc::new(FakeClock(AtomicI64::new(1_800_000_000_000)));
    let rotated = Arc::new(Mutex::new(Vec::<String>::new()));
    let r = rotated.clone();
    let hook: RotationHook = Arc::new(move |t: &str| {
        r.lock().unwrap().push(t.to_owned());
        Ok(())
    });
    let account = AccountId::new();
    let http = HttpClient::new(&pki.trust(), T).unwrap();
    let tokens = RefreshingTokens::new(http, provider, account, clock.clone(), Zeroizing::new("rt-1".into()), Some(hook));

    // No access token in RAM yet: refreshed with rt-1; the rotated refresh token is persisted.
    assert_eq!(tokens.access_token().await.unwrap().as_str(), "at-1");
    assert!(bodies.lock().unwrap()[0].contains("grant_type=refresh_token") && bodies.lock().unwrap()[0].contains("refresh_token=rt-1"));
    assert_eq!(*rotated.lock().unwrap(), vec!["rt-2".to_owned()]);
    // Still valid: served from memory.
    assert_eq!(tokens.access_token().await.unwrap().as_str(), "at-1");
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    // Expired: refreshed with the rotated token, which the provider has revoked.
    clock.0.fetch_add(3_600_000, Ordering::SeqCst);
    assert_eq!(tokens.access_token().await, Err(ErrorCode::AuthRequired { account }));
    assert!(bodies.lock().unwrap()[1].contains("refresh_token=rt-2"));
    // Automatic retries stop: no further request reaches the provider.
    assert_eq!(tokens.access_token().await, Err(ErrorCode::AuthRequired { account }));
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

fn session_json(port: u16) -> String {
    json!({
      "capabilities": {
        "urn:ietf:params:jmap:core": {"maxSizeUpload": 50_000_000, "maxCallsInRequest": 32, "maxObjectsInGet": 500, "maxObjectsInSet": 500},
        "urn:ietf:params:jmap:mail": {}, "urn:ietf:params:jmap:submission": {}
      },
      "accounts": {
        "a1": {"name": "alice@company.example", "isPersonal": true, "isReadOnly": false,
               "accountCapabilities": {"urn:ietf:params:jmap:mail": {},
                 "urn:ietf:params:jmap:submission": {"maxDelayedSend": 86400}}},
        "s9": {"name": "support@company.example", "isPersonal": false, "isReadOnly": false,
               "accountCapabilities": {"urn:ietf:params:jmap:mail": {}, "urn:ietf:params:jmap:submission": {}}}
      },
      "primaryAccounts": {"urn:ietf:params:jmap:mail": "a1"},
      "username": "alice@company.example",
      "apiUrl": format!("https://localhost:{port}/jmap/api"),
      "downloadUrl": format!("https://localhost:{port}/jmap/download/{{accountId}}/{{blobId}}/{{name}}"),
      "uploadUrl": format!("https://localhost:{port}/jmap/upload/{{accountId}}/"),
      "eventSourceUrl": format!("https://localhost:{port}/jmap/events?types={{types}}&closeafter={{closeafter}}&ping={{ping}}"),
      "state": "st"
    })
    .to_string()
}

/// A JMAP stand-in: the session document plus `api(method, args, call_number)` for API calls.
async fn jmap_server<F>(api: F) -> (Pki, JmapBackend)
where
    F: Fn(&str, &Value, usize) -> Value + Send + Sync + 'static,
{
    let pki = Pki::new();
    let (listener, port) = listen().await;
    let n = AtomicUsize::new(0);
    serve_https(listener, pki.acceptor(&[b"http/1.1"]), move |req: HttpRequest| {
        if req.header("authorization").is_none() {
            return (401, "{}".into());
        }
        match (req.method.as_str(), req.path.split('?').next().unwrap_or_default()) {
            ("GET", "/jmap/session") => (200, session_json(port)),
            ("GET", "/jmap/events") => (
                200,
                "event: state\ndata: {\"@type\":\"StateChange\",\"changed\":{\"a1\":{\"Email\":\"s9\"}}}\n\n".into(),
            ),
            ("POST", "/jmap/api") => {
                let body: Value = serde_json::from_slice(&req.body).unwrap();
                let calls = body["methodCalls"].as_array().unwrap();
                let i = n.fetch_add(1, Ordering::SeqCst);
                let responses: Vec<Value> = calls
                    .iter()
                    .map(|c| {
                        let (method, args, id) = (c[0].as_str().unwrap(), &c[1], c[2].as_str().unwrap());
                        let out = api(method, args, i);
                        match out.get("error") {
                            Some(kind) => json!(["error", {"type": kind}, id]),
                            None => json!([method, out, id]),
                        }
                    })
                    .collect();
                (200, json!({"methodResponses": responses, "sessionState": "st"}).to_string())
            }
            _ => (404, "{}".into()),
        }
    });
    let backend = JmapBackend::new(JmapConfig {
        account: AccountId::new(),
        session_url: format!("https://localhost:{port}/jmap/session"),
        credentials: Credentials::Password { user: "alice@company.example".into(), password: Zeroizing::new("pw".into()) },
        http: HttpClient::new(&pki.trust(), T).unwrap(),
        clock: Arc::new(SystemClock::new()),
        jmap_account: None,
    });
    (pki, backend)
}

/// JMAP `cannotCalculateChanges` → drop the mapping and resync within the window.
#[tokio::test]
async fn jmap_cannot_calculate_changes_demands_a_resync() {
    let (_pki, b) = jmap_server(|method, _, _| match method {
        "Email/changes" => json!({"error": "cannotCalculateChanges"}),
        _ => json!({"error": "invalidResultReference"}),
    })
    .await;
    let req = ChangesRequest { scope: SyncScope::Account, since: Some(SyncCursor::Jmap { state: "old".into() }), window_start: None };
    assert_eq!(b.fetch_changes(&req).await.unwrap(), ChangesOutcome::ResyncRequired);
}

#[tokio::test]
async fn jmap_changes_report_upserts_and_destroys() {
    let (_pki, b) = jmap_server(|method, args, _| match method {
        "Email/changes" => {
            assert_eq!(args["sinceState"], "s1");
            json!({"oldState": "s1", "newState": "s2", "hasMoreChanges": false, "created": ["M2"], "updated": [], "destroyed": ["M0"]})
        }
        "Email/get" => {
            // Back-references resolve on the server; the stand-in answers `created` only.
            let path = args["#ids"]["path"].as_str().unwrap();
            if path == "/created" {
                json!({"state": "s2", "list": [{"id": "M2", "blobId": "B2", "threadId": "T1", "mailboxIds": {"inbox": true},
                       "keywords": {"$seen": true}, "size": 42, "receivedAt": "2026-12-08T01:00:00Z"}], "notFound": []})
            } else {
                json!({"state": "s2", "list": [], "notFound": []})
            }
        }
        _ => json!({"error": "unknownMethod"}),
    })
    .await;
    let req = ChangesRequest { scope: SyncScope::Account, since: Some(SyncCursor::Jmap { state: "s1".into() }), window_start: None };
    let ChangesOutcome::Changes { changes } = b.fetch_changes(&req).await.unwrap() else { panic!("expected changes") };
    assert_eq!(changes.upserted.len(), 1);
    assert_eq!(changes.upserted[0].server, ServerMessageRef::Jmap { id: JmapEmailId("M2".into()) });
    assert_eq!(changes.destroyed, vec![ServerMessageRef::Jmap { id: JmapEmailId("M0".into()) }]);
    assert_eq!(changes.cursor, SyncCursor::Jmap { state: "s2".into() });
}

fn assign_op(guard_state: &str) -> RemoteOp {
    RemoteOp::PatchKeywords {
        target: ServerMessageRef::Jmap { id: JmapEmailId("M1".into()) },
        set: vec![Keyword::new("vm-assigned-bob").unwrap()],
        unset: vec![],
        guard: Some(ConcurrencyGuard::JmapState { state: guard_state.into() }),
    }
}

/// shared-mailbox › a state bump caused by another message is retried silently over the wire.
#[tokio::test]
async fn guarded_update_retries_when_only_other_messages_changed() {
    let (_pki, b) = jmap_server(|method, args, i| match (method, i) {
        ("Email/set", 0) => json!({"error": "stateMismatch"}),
        ("Email/changes", _) => json!({"oldState": "s1", "newState": "s2", "hasMoreChanges": false, "created": [], "updated": ["M9"], "destroyed": []}),
        ("Email/set", _) => {
            assert_eq!(args["ifInState"], "s2");
            json!({"oldState": "s2", "newState": "s3", "updated": {"M1": null}})
        }
        _ => json!({"error": "unknownMethod"}),
    })
    .await;
    assert_eq!(b.apply_op(&assign_op("s1")).await.unwrap(), OpOutcome::Applied { created: None });
}

/// shared-mailbox › a concurrent change to the same message is a conflict, never overwritten.
#[tokio::test]
async fn guarded_update_reports_a_conflict_on_the_target() {
    let (_pki, b) = jmap_server(|method, _, _| match method {
        "Email/set" => json!({"error": "stateMismatch"}),
        "Email/changes" => json!({"oldState": "s1", "newState": "s2", "hasMoreChanges": false, "created": [], "updated": ["M1"], "destroyed": []}),
        _ => json!({"error": "unknownMethod"}),
    })
    .await;
    assert_eq!(b.apply_op(&assign_op("s1")).await.unwrap(), OpOutcome::Conflict);
}

#[tokio::test]
async fn deleted_target_is_reported_gone() {
    let (_pki, b) = jmap_server(|method, _, _| match method {
        "Email/set" => json!({"oldState": "s1", "newState": "s1", "notUpdated": {"M1": {"type": "notFound"}}}),
        _ => json!({"error": "unknownMethod"}),
    })
    .await;
    let op = RemoteOp::SetKeyword { target: ServerMessageRef::Jmap { id: JmapEmailId("M1".into()) }, keyword: Keyword::new("$seen").unwrap() };
    assert_eq!(b.apply_op(&op).await.unwrap(), OpOutcome::TargetGone);
}

#[tokio::test]
async fn delayed_send_beyond_the_server_limit_is_refused_before_commit() {
    let (_pki, b) = jmap_server(|_, _, _| json!({"error": "unknownMethod"})).await;
    let later = SystemClock::new().now_utc().saturating_add_millis(2 * 86_400_000);
    let req = SubmitRequest {
        raw: b"Subject: x\r\n\r\nbody\r\n".to_vec(),
        envelope_from: EmailAddress { name: None, addr: "alice@company.example".into() },
        recipients: vec![EmailAddress { name: None, addr: "bob@company.example".into() }],
        send_at: Some(later),
        identity_id: None,
    };
    let err = b.submit(&req).await.unwrap_err();
    assert_eq!(err.code, ErrorCode::CapabilityMissing { capability: RequiredCapability::DelayedSend });
    assert_eq!(err.phase, SubmitPhase::BeforeCommit);
}

#[tokio::test]
async fn push_event_for_the_account_signals_a_change() {
    let (_pki, b) = jmap_server(|_, _, _| json!({"error": "unknownMethod"})).await;
    assert_eq!(b.wait_for_change(Duration::from_secs(5)).await.unwrap(), PushSignal::Changed);
    assert!(b.capabilities().await.unwrap().delayed_send.is_some());
}

#[tokio::test]
async fn revoked_credentials_surface_as_auth_required() {
    let pki = Pki::new();
    let (listener, port) = listen().await;
    serve_https(listener, pki.acceptor(&[b"http/1.1"]), |_| (401, "{}".into()));
    let account = AccountId::new();
    let b = JmapBackend::new(JmapConfig {
        account,
        session_url: format!("https://localhost:{port}/jmap/session"),
        credentials: Credentials::Password { user: "alice".into(), password: Zeroizing::new("wrong".into()) },
        http: HttpClient::new(&pki.trust(), T).unwrap(),
        clock: Arc::new(SystemClock::new()),
        jmap_account: None,
    });
    assert_eq!(b.list_mailboxes().await, Err(ErrorCode::AuthRequired { account }));
}

/// The engine hands its account sync cursor (possibly a full-sync cursor) as the guard.
#[tokio::test]
async fn guard_accepts_an_encoded_full_sync_cursor() {
    let (_pki, b) = jmap_server(|method, args, _| match method {
        "Email/set" => {
            assert_eq!(args["ifInState"], "s1");
            json!({"oldState": "s1", "newState": "s2", "updated": {"M1": null}})
        }
        _ => json!({"error": "unknownMethod"}),
    })
    .await;
    assert_eq!(b.apply_op(&assign_op("vm-full|M7|s1")).await.unwrap(), OpOutcome::Applied { created: None });
}

/// folders-labels-rules › moving a folder re-parents it with one `Mailbox/set`.
#[tokio::test]
async fn rename_can_move_a_mailbox_under_another_parent() {
    let (_pki, b) = jmap_server(|method, args, _| match method {
        "Mailbox/set" => {
            assert_eq!(args["update"]["mb1"]["name"], "Khách hàng 2026");
            assert_eq!(args["update"]["mb1"]["parentId"], "mb2");
            json!({"oldState": "m1", "newState": "m2", "updated": {"mb1": null}})
        }
        _ => json!({"error": "unknownMethod"}),
    })
    .await;
    let target = ServerMailboxRef::Jmap { id: "mb1".into() };
    let parent = ServerMailboxRef::Jmap { id: "mb2".into() };
    assert_eq!(b.rename_mailbox(&target, "Khách hàng 2026", Some(Some(&parent))).await.unwrap(), target);
}

/// shared-mailbox › a shared account is opened as its own backend on the same session.
#[tokio::test]
async fn shared_account_backend_works_on_the_shared_account_id() {
    let (_pki, b) = jmap_server(|method, args, _| match method {
        "Mailbox/get" => {
            assert_eq!(args["accountId"], "s9");
            json!({"accountId": "s9", "state": "m1", "list": [], "notFound": []})
        }
        _ => json!({"error": "unknownMethod"}),
    })
    .await;
    let shared = b.shared_accounts().await.unwrap();
    assert_eq!(shared.len(), 1);
    let support = b.open_shared(&shared[0]).unwrap();
    assert!(support.list_mailboxes().await.unwrap().is_empty());
    let bad = RemoteSharedAccount { account_id: "bad id".into(), name: "x".into(), read_only: true };
    assert!(b.open_shared(&bad).is_err());
}
