//! `vietmail-cli`: the headless composition root (frontend-ui-shell › Headless Engine API Contract
//! and Reference CLI). It wires storage, net and the Windows adapters into the engine through
//! `vietmail-host` and exposes every engine `Command` and `Query` as JSON; see `cli::USAGE`.
#![forbid(unsafe_code)]

mod cli;
#[cfg(test)]
mod tests;

use std::io::Write;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let runtime = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(rt) => rt,
        Err(_) => std::process::exit(cli::EXIT_REFUSED),
    };
    let stdin = std::io::stdin();
    let mut input = stdin.lock();
    let mut out = std::io::stdout().lock();
    let code = runtime.block_on(cli::run(&args, host_options, &mut input, &mut out));
    let _ = out.flush();
    std::process::exit(code);
}

#[cfg(windows)]
fn host_options(data_dir: std::path::PathBuf, background: bool) -> vietmail_host::HostOptions {
    vietmail_host::HostOptions::windows(data_dir, background)
}

#[cfg(target_os = "macos")]
fn host_options(data_dir: std::path::PathBuf, background: bool) -> vietmail_host::HostOptions {
    vietmail_host::HostOptions::macos(data_dir, background)
}

/// Only the Windows and macOS adapters exist so far; elsewhere secrets would have nowhere safe to go.
#[cfg(not(any(windows, target_os = "macos")))]
fn host_options(_: std::path::PathBuf, _: bool) -> vietmail_host::HostOptions {
    let _ = writeln!(std::io::stderr(), "vietmail-cli: only Windows and macOS are supported for now");
    std::process::exit(cli::EXIT_REFUSED)
}
