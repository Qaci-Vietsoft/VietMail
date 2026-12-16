//! frontend-ui-shell › Chạy toàn bộ vòng đời email qua giao diện dòng lệnh headless, on the real
//! engine and store with offline fixtures and a loopback JMAP server.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use std::path::Path;
use std::sync::Arc;

use serde_json::{Value, json};
use vietmail_core_types::{AccountId, UtcTimestamp};
use vietmail_host::HostOptions;
use vietmail_host::seed::{MemorySecrets, Seed, SeedMessage};
use vietmail_net::tls::TrustAnchors;
use vietmail_ports::SecretStore;

use crate::cli::{self, EXIT_OK, EXIT_REFUSED, EXIT_USAGE};

#[path = "../../../crates/net/tests/support/mod.rs"]
mod transport_support;

const PASSWORD: &str = "app-pass-Đặng-77";

struct World {
    dir: tempfile::TempDir,
    secrets: Arc<MemorySecrets>,
    account: AccountId,
}

fn mail(from: &str, subject: &str, body: &str) -> Vec<u8> {
    format!(
        "From: {from}\r\nTo: an@company.edu.vn\r\nSubject: {subject}\r\nDate: Tue, 8 Dec 2026 08:00:00 +0700\r\n\
         MIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Transfer-Encoding: 8bit\r\n\r\n{body}\r\n"
    )
    .into_bytes()
}

/// A data directory with an offline account holding two messages.
fn world() -> World {
    let dir = tempfile::tempdir().unwrap();
    let seed = Seed::open(dir.path()).unwrap();
    let (account, inbox) = seed.account("an@company.edu.vn").unwrap();
    for (from, subject, body) in [
        ("ketoan@company.edu.vn", "Báo cáo tài chính quý 4", "Em gửi anh báo cáo tài chính."),
        ("binh@company.edu.vn", "Lịch họp", "Họp lúc 9 giờ."),
    ] {
        let raw = mail(from, subject, body);
        let keywords: &[&str] = if subject == "Lịch họp" { &["vm-label-lich-hop"] } else { &[] };
        let m = SeedMessage { from, subject, received_at: UtcTimestamp::from_millis(1_796_688_000_000), raw: &raw, keywords };
        seed.message(account, inbox, &m).unwrap();
    }
    drop(seed);
    World { dir, secrets: Arc::new(MemorySecrets::default()), account }
}

/// Runs the CLI in-process; returns the exit code and the JSON lines written.
async fn cli(dir: &Path, secrets: &Arc<MemorySecrets>, args: &[&str], stdin: &str) -> (i32, Vec<Value>) {
    cli_with_trust(dir, secrets, args, stdin, TrustAnchors::Platform).await
}

async fn cli_with_trust(
    dir: &Path,
    secrets: &Arc<MemorySecrets>,
    args: &[&str],
    stdin: &str,
    trust: TrustAnchors,
) -> (i32, Vec<Value>) {
    let mut argv = vec!["--data-dir".to_owned(), dir.display().to_string()];
    argv.extend(args.iter().map(|a| (*a).to_owned()));
    let secrets = Arc::clone(secrets) as Arc<dyn SecretStore>;
    let options = move |data_dir, background| HostOptions { data_dir, secrets, crypto: None, trust, background, spell_checker: None };
    let mut out = Vec::new();
    let code = cli::run(&argv, options, &mut stdin.as_bytes(), &mut out).await;
    let lines = String::from_utf8(out).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    (code, lines)
}

async fn ok(w: &World, args: &[&str]) -> Value {
    let (code, lines) = cli(w.dir.path(), &w.secrets, args, "").await;
    assert_eq!(code, EXIT_OK, "{args:?} -> {lines:?}");
    lines[0]["ok"].clone()
}

#[tokio::test(flavor = "multi_thread")]
async fn threads_by_label_cli_matches_the_engine_json_query() {
    let w = world();
    let account = w.account.to_string();
    let result = ok(&w, &["threads-by-label", &account, "LỊCH HỌP", "--sort", "subject", "--pinned-first", "--limit", "1"]).await;
    assert_eq!(result["threads"][0]["subject"], "Lịch họp");
    assert_eq!(result["total"], 1);

    let query = json!({
        "kind": "threads_by_label", "account": account, "label": "lịch họp",
        "sort": "subject", "pinned_first": true, "page": {"offset": 0, "limit": 1},
    });
    assert_eq!(result, ok(&w, &["query", &query.to_string()]).await);
    let (code, _) = cli(w.dir.path(), &w.secrets, &["threads-by-label", &account, "Lịch họp", "--offset", "-1"], "").await;
    assert_eq!(code, EXIT_USAGE);
}

#[tokio::test(flavor = "multi_thread")]
async fn demo_seed_exposes_invoice_reports_and_an_offline_receipt_confirmation() {
    let dir = tempfile::tempdir().unwrap();
    let secrets = Arc::new(MemorySecrets::default());
    let (code, lines) = cli(dir.path(), &secrets, &["demo", "seed"], "").await;
    assert_eq!(code, EXIT_OK, "{lines:?}");
    let ids = &lines[0]["ok"];
    let receipt = &ids["read_receipt"];
    let invoice = &ids["invoice"];
    let account = ids["account"].as_str().unwrap().parse().unwrap();
    let w = World { dir, secrets, account };

    let list = json!({"kind": "e_invoices", "account": account, "message": invoice});
    let parsed = ok(&w, &["query", &list.to_string()]).await;
    assert_eq!(parsed["invoices"][0]["summary"]["number"], "0001234");
    for format in ["csv", "json"] {
        let report = json!({"kind": "e_invoice_report", "account": account, "messages": [invoice], "format": format});
        let result = ok(&w, &["query", &report.to_string()]).await;
        let text = result["text"].as_str().unwrap();
        if format == "json" {
            let rows: Value = serde_json::from_str(text).unwrap();
            assert_eq!(rows[0]["seller"]["name"], "Công ty TNHH Phần mềm Minh Hà");
        } else {
            assert!(text.contains("\"C26TAA\",\"0001234\",\"2026-12-08\""), "{text}");
        }
    }

    let read = json!({"command": "read_message", "account": account, "message": receipt}).to_string();
    let reading = ok(&w, &["exec", &read]).await;
    assert_eq!(reading["view"]["read_receipt"]["to"]["addr"], "hopdong@vietsoft-demo.example");
    assert_eq!(reading["view"]["read_receipt"]["differs_from_sender"], false);
    let send = json!({"command": "send_read_receipt", "account": account, "message": receipt}).to_string();
    let queued = ok(&w, &["exec", &send]).await;
    assert_eq!(queued["item"]["recipients"][0]["addr"], "hopdong@vietsoft-demo.example");
    assert!(ok(&w, &["exec", &read]).await["view"]["read_receipt"].is_null());

    let (code, _) = cli(w.dir.path(), &w.secrets, &["demo", "seed"], "").await;
    assert_eq!(code, EXIT_USAGE);
    assert_eq!(ok(&w, &["query", r#"{"kind":"accounts"}"#]).await["accounts"].as_array().unwrap().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn search_without_accents_draft_send_with_undo_window_and_undo_all_return_json() {
    let w = world();
    let a = w.account.to_string();

    let accounts = ok(&w, &["query", r#"{"kind":"accounts"}"#]).await;
    assert_eq!(accounts["result"], "accounts");
    assert_eq!(accounts["accounts"][0]["record"]["address"]["addr"], "an@company.edu.vn");

    // Search without diacritics finds the Vietnamese subject.
    let hits = ok(&w, &["query", &json!({"kind": "search", "account": a, "query": "bao cao tai chinh", "mailbox": null}).to_string()]).await;
    assert_eq!(hits["messages"].as_array().unwrap().len(), 1, "{hits}");
    assert_eq!(hits["messages"][0]["subject"], "Báo cáo tài chính quý 4");

    // Draft, then send with an undo window, then undo: back to a draft, nothing transmitted.
    let draft = ok(&w, &["exec", &json!({"command": "create_draft", "account": a, "kind": {"kind": "new"}}).to_string()]).await;
    let draft_id = draft["draft"]["id"].as_str().unwrap().to_owned();
    let mut content = draft["draft"]["content"].clone();
    content["to"] = json!([{"addr": "ketoan@company.edu.vn"}]);
    content["subject"] = json!("Re: Báo cáo");
    content["text"] = json!("Anh đã nhận.");
    ok(&w, &["exec", &json!({"command": "update_draft", "account": a, "draft": draft_id, "content": content}).to_string()]).await;
    let send = json!({"command": "send", "account": a, "draft": draft_id, "schedule": {"when": "undo_window", "seconds": 10}});
    let item = ok(&w, &["exec", &send.to_string()]).await;
    let item_id = item["item"]["id"].as_str().unwrap().to_owned();
    let outbox = ok(&w, &["query", &json!({"kind": "outbox", "account": a}).to_string()]).await;
    assert_eq!(outbox["items"].as_array().unwrap().len(), 1, "{outbox}");
    ok(&w, &["exec", &json!({"command": "undo_send", "account": a, "item": item_id}).to_string()]).await;
    let outbox = ok(&w, &["query", &json!({"kind": "outbox", "account": a}).to_string()]).await;
    assert!(outbox["items"].as_array().unwrap().is_empty(), "{outbox}");
    let back = ok(&w, &["query", &json!({"kind": "draft", "account": a, "draft": draft_id}).to_string()]).await;
    assert_eq!(back["draft"]["content"]["text"], "Anh đã nhận.");
}

#[tokio::test(flavor = "multi_thread")]
async fn run_mode_answers_each_line_reports_bad_lines_and_streams_events() {
    let w = world();
    let a = w.account.to_string();
    let script = [
        json!({"kind": "mailboxes", "account": a}).to_string(),
        "{not json".to_owned(),
        json!({"neither": 1}).to_string(),
        json!({"command": "remove_account", "account": a, "purge_local_data": true}).to_string(),
        json!({"kind": "accounts"}).to_string(),
    ]
    .join("\n");
    let (code, lines) = cli(w.dir.path(), &w.secrets, &["run"], &script).await;
    assert_eq!(code, EXIT_OK);
    assert_eq!(lines[0]["ok"]["mailboxes"].as_array().unwrap().len(), 6, "Inbox, Drafts, Sent, Junk, Trash, Archive");
    assert_eq!(lines[1]["error"]["code"], "invalid_request");
    assert_eq!(lines[2]["error"]["code"], "invalid_request");
    assert_eq!(lines[3]["ok"]["result"], "done");
    assert_eq!(lines[4], json!({"event": {"event": "account_removed", "account": a}}));
    assert_eq!(lines[5]["ok"]["accounts"], json!([]));
}

#[tokio::test(flavor = "multi_thread")]
async fn accounts_are_added_with_the_password_from_stdin_listed_without_it_and_removed() {
    let w = world();
    let args = [
        "account", "add", "--address", "an@other.example", "--provider", "generic_imap", "--imap", "127.0.0.1:9", "--smtp",
        "127.0.0.1:9:starttls",
    ];
    let (code, lines) = cli(w.dir.path(), &w.secrets, &args, &format!("{PASSWORD}\r\n")).await;
    assert_eq!(code, EXIT_OK, "{lines:?}");
    let id = lines[0]["ok"]["id"].as_str().unwrap().to_owned();
    assert_eq!(w.secrets.all(), vec![PASSWORD.as_bytes().to_vec()], "password stored, line ending trimmed");

    let listed = ok(&w, &["account", "list"]).await;
    assert_eq!(listed["accounts"].as_array().unwrap().len(), 2);
    assert_eq!(listed["servers"][&id]["smtp"], json!({"host": "127.0.0.1", "port": 9, "tls": "starttls"}));
    assert!(!listed.to_string().contains(PASSWORD));

    ok(&w, &["account", "remove", &id, "--purge"]).await;
    assert!(w.secrets.all().is_empty());
    assert_eq!(ok(&w, &["account", "list"]).await["accounts"].as_array().unwrap().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn malformed_requests_exit_2_and_engine_refusals_exit_1_with_the_error_code() {
    let w = world();
    let (code, lines) = cli(w.dir.path(), &w.secrets, &["exec", r#"{"command":"fly"}"#], "").await;
    assert_eq!((code, lines[0]["error"]["code"].as_str()), (EXIT_USAGE, Some("invalid_request")));

    let (code, lines) = cli(w.dir.path(), &w.secrets, &["account", "add", "--address", "x@y.example"], "").await;
    assert_eq!(code, EXIT_USAGE, "{lines:?}");

    let stranger = AccountId::new().to_string();
    let (code, lines) =
        cli(w.dir.path(), &w.secrets, &["query", &json!({"kind": "mailboxes", "account": stranger}).to_string()], "").await;
    assert_eq!(code, EXIT_REFUSED, "{lines:?}");
    assert!(lines[0]["error"]["code"].is_string());

    // The request may come from stdin.
    let (code, lines) = cli(w.dir.path(), &w.secrets, &["query", "-"], r#"{"kind":"accounts"}"#).await;
    assert_eq!(code, EXIT_OK);
    assert_eq!(lines[0]["ok"]["result"], "accounts");
}

#[tokio::test(flavor = "multi_thread")]
async fn jmap_account_lifecycle_runs_through_the_cli() {
    use std::sync::Mutex;

    use transport_support::{HttpRequest, Pki, listen, serve_https};
    use vietmail_core_types::RuleId;
    use vietmail_ports::Clock;

    let pki = Pki::new();
    let (listener, port) = listen().await;
    let dir = tempfile::tempdir().unwrap();
    let secrets = Arc::new(MemorySecrets::default());
    let uploads = Arc::new(Mutex::new(Vec::new()));
    let seen_uploads = Arc::clone(&uploads);
    let base = format!("https://localhost:{port}");
    let session = json!({
        "capabilities": {
            "urn:ietf:params:jmap:core": {"maxSizeUpload": 1000000},
            "urn:ietf:params:jmap:mail": {},
            "urn:ietf:params:jmap:sieve": {}
        },
        "accounts": {
            "alice": {"name": "alice@example.test", "isPersonal": true, "isReadOnly": false,
                      "accountCapabilities": {"urn:ietf:params:jmap:mail": {}, "urn:ietf:params:jmap:sieve": {}}},
            "support": {"name": "support@example.test", "isPersonal": false, "isReadOnly": true,
                        "accountCapabilities": {"urn:ietf:params:jmap:mail": {}}}
        },
        "primaryAccounts": {"urn:ietf:params:jmap:mail": "alice"},
        "username": "alice@example.test",
        "eventSourceUrl": format!("{base}/events?types={{types}}"),
        "apiUrl": format!("{base}/api"),
        "downloadUrl": format!("{base}/download/{{accountId}}/{{blobId}}/{{name}}"),
        "uploadUrl": format!("{base}/upload/{{accountId}}/"),
        "state": "session"
    })
    .to_string();
    let received_at = vietmail_ports::SystemClock::new().now_utc().to_rfc3339();
    let raw = String::from_utf8(mail("acct@example.test", "Báo cáo tài chính", "Em gửi báo cáo.")).unwrap();
    serve_https(listener, pki.acceptor(&[b"http/1.1"]), move |req: HttpRequest| {
        if req.header("authorization").is_none() {
            return (401, "{}".into());
        }
        match (req.method.as_str(), req.path.split('?').next().unwrap_or_default()) {
            ("GET", "/session") => (200, session.clone()),
            ("GET", "/download/alice/report-blob/blob") => (200, raw.clone()),
            ("POST", "/upload/alice/") if req.header("content-type") == Some("application/sieve") => {
                let mut uploaded = seen_uploads.lock().unwrap();
                uploaded.push(String::from_utf8(req.body).unwrap());
                (201, json!({"blobId": format!("script-{}", uploaded.len())}).to_string())
            }
            ("POST", "/api") => {
                let body: Value = serde_json::from_slice(&req.body).unwrap();
                let replies: Vec<_> = body["methodCalls"].as_array().unwrap().iter().map(|call| {
                    let method = call[0].as_str().unwrap();
                    let personal = call[1]["accountId"] == "alice";
                    let result = match method {
                        "Mailbox/get" if personal => json!({"list": [
                            {"id": "inbox", "name": "Inbox", "role": "inbox"},
                            {"id": "archive", "name": "Archive", "role": "archive"},
                            {"id": "drafts", "name": "Drafts", "role": "drafts"}
                        ]}),
                        "Mailbox/get" => json!({"list": [{"id": "shared-inbox", "name": "Support", "role": "inbox"}]}),
                        "Email/query" if personal => json!({"ids": ["report"], "total": 1, "queryState": "q1"}),
                        "Email/query" => json!({"ids": [], "total": 0, "queryState": "q1"}),
                        "Email/get" if personal => json!({"state": "e1", "list": [{
                            "id": "report", "threadId": "t1", "blobId": "report-blob", "mailboxIds": {"inbox": true},
                            "receivedAt": received_at, "size": raw.len(),
                            "headers": [
                                {"name": "From", "value": "acct@example.test"},
                                {"name": "Subject", "value": "=?UTF-8?Q?B=C3=A1o_c=C3=A1o_t=C3=A0i_ch=C3=ADnh?="}
                            ]
                        }]}),
                        "Email/get" | "SieveScript/get" => json!({"state": "e1", "list": []}),
                        "Email/changes" => json!({"oldState": "e1", "newState": "e1", "hasMoreChanges": false,
                                                  "created": [], "updated": [], "destroyed": []}),
                        "SieveScript/set" => {
                            let created: serde_json::Map<String, Value> = call[1]["create"].as_object().unwrap().iter()
                                .map(|(key, script)| (key.clone(), json!({"id": script["blobId"]}))).collect();
                            json!({"created": created})
                        }
                        _ => return json!(["error", {"type": "unknownMethod"}, call[2]]),
                    };
                    json!([method, result, call[2]])
                }).collect();
                (200, json!({"methodResponses": replies, "sessionState": "session"}).to_string())
            }
            _ => (404, "{}".into()),
        }
    });

    let add = [
        "account",
        "add",
        "--address",
        "alice@example.test",
        "--provider",
        "stalwart",
        "--jmap",
        &format!("{base}/session"),
    ];
    let (code, added) = cli_with_trust(dir.path(), &secrets, &add, "fixture-test\n", pki.trust()).await;
    assert_eq!(code, EXIT_OK, "{added:?}");
    let account = added[0]["ok"]["id"].as_str().unwrap();
    let invoke = async |verb: &str, request: Value| {
        let (code, lines) = cli_with_trust(dir.path(), &secrets, &[verb, &request.to_string()], "", pki.trust()).await;
        assert_eq!(code, EXIT_OK, "{request} -> {lines:?}");
        lines[0]["ok"].clone()
    };
    let sync = invoke("exec", json!({"command": "sync_now", "account": account})).await;
    assert_eq!(sync["result"], "synced");
    let hits = invoke("query", json!({"kind": "search", "account": account, "query": "bao cao tai chinh"})).await;
    assert_eq!(hits["messages"].as_array().unwrap().len(), 1);
    assert_eq!(hits["messages"][0]["subject"], "Báo cáo tài chính");

    let folders = invoke("query", json!({"kind": "mailboxes", "account": account})).await;
    let archive = folders["mailboxes"].as_array().unwrap().iter().find(|m| m["record"]["name"] == "Archive").unwrap();
    let rules = invoke(
        "exec",
        json!({
            "command": "save_rules", "account": account, "rules": [{
                "id": RuleId::new(), "name": "Archive reports", "enabled": true, "created_at": 0,
                "match_mode": "all", "conditions": [{"field": "subject", "op": "contains", "value": "Báo cáo"}],
                "actions": [{"action": "move_to", "mailbox": archive["record"]["id"]}]
            }]
        }),
    )
    .await;
    assert_eq!(rules, json!({"result": "rules_saved", "on_server": true}));
    {
        let scripts = uploads.lock().unwrap();
        assert!(scripts.iter().any(|s| s.contains("fileinto :mailboxid \"archive\"") && s.contains("Báo cáo")));
        assert!(scripts.iter().any(|s| s.contains("include :personal \"vietmail-rules\"")));
    }

    let mounted = invoke("exec", json!({"command": "refresh_shared_mailboxes", "account": account})).await;
    assert_eq!(mounted["result"], "shared_mounted");
    let accounts = invoke("query", json!({"kind": "accounts"})).await;
    let share = accounts["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["record"]["address"]["addr"] == "support@example.test")
        .unwrap();
    assert_eq!(mounted["accounts"], json!([share["record"]["id"]]));
    assert_eq!(share["record"]["shared"]["parent"], account);
    assert_eq!(share["record"]["shared"]["read_only"], true);
}
