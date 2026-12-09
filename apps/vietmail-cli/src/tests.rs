//! frontend-ui-shell › Chạy toàn bộ vòng đời email qua giao diện dòng lệnh headless, on the real
//! engine and store with an offline account (no server: the live Stalwart run is still open).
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
        let m = SeedMessage { from, subject, received_at: UtcTimestamp::from_millis(1_796_688_000_000), raw: &raw, keywords: &[] };
        seed.message(account, inbox, &m).unwrap();
    }
    drop(seed);
    World { dir, secrets: Arc::new(MemorySecrets::default()), account }
}

/// Runs the CLI in-process; returns the exit code and the JSON lines written.
async fn cli(dir: &Path, secrets: &Arc<MemorySecrets>, args: &[&str], stdin: &str) -> (i32, Vec<Value>) {
    let mut argv = vec!["--data-dir".to_owned(), dir.display().to_string()];
    argv.extend(args.iter().map(|a| (*a).to_owned()));
    let secrets = Arc::clone(secrets) as Arc<dyn SecretStore>;
    let options = move |data_dir, background| HostOptions { data_dir, secrets, crypto: None, trust: TrustAnchors::Platform, background };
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
