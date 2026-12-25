//! `vietmail-mcp`: the MCP server binary. Speaks JSON-RPC 2.0 over stdio, one message per line;
//! stdout carries protocol messages only, diagnostics go to stderr.
//!
//! Usage: `vietmail-mcp [--data-dir DIR]` (defaults to `FECO_APP_DATA_DIR` or `%LOCALAPPDATA%\VietMail`). The desktop app and
//! this server cannot hold the same data directory at once (the store is locked by its owner).
#![forbid(unsafe_code)]

use std::io::{BufRead, Write};

use vietmail_mcp::Gateway;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let data_dir = match args.iter().position(|a| a == "--data-dir") {
        Some(at) => match args.get(at + 1) {
            Some(dir) => std::path::PathBuf::from(dir),
            None => fail("--data-dir needs a value"),
        },
        None => vietmail_host::default_data_dir(),
    };
    let Ok(runtime) = tokio::runtime::Builder::new_current_thread().enable_all().build() else {
        fail("could not start the runtime")
    };
    runtime.block_on(serve(data_dir));
}

async fn serve(data_dir: std::path::PathBuf) {
    let host = match vietmail_host::Host::open(options(data_dir)).await {
        Ok(h) => h,
        Err(e) => fail(&format!("cannot open the mailbox: {}", serde_json::json!(e))),
    };
    let gateway = Gateway::new(host.engine());
    let stdin = std::io::stdin();
    let mut out = std::io::stdout().lock();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        if let Some(reply) = gateway.handle_line(&line).await
            && writeln!(out, "{reply}").and_then(|()| out.flush()).is_err()
        {
            break;
        }
    }
}

#[cfg(windows)]
fn options(data_dir: std::path::PathBuf) -> vietmail_host::HostOptions {
    // Long-lived: keep accounts in sync while the agent works.
    vietmail_host::HostOptions::windows(data_dir, true)
}

#[cfg(target_os = "macos")]
fn options(data_dir: std::path::PathBuf) -> vietmail_host::HostOptions {
    vietmail_host::HostOptions::macos(data_dir, true)
}

#[cfg(not(any(windows, target_os = "macos")))]
fn options(_: std::path::PathBuf) -> vietmail_host::HostOptions {
    fail("only Windows and macOS are supported for now")
}

fn fail(message: &str) -> ! {
    let _ = writeln!(std::io::stderr(), "vietmail-mcp: {message}");
    std::process::exit(1)
}
