//! `vietmail-desktop`: opens the data directory (seeding the sample mailbox on first run),
//! starts the engine with background sync, and shows the window.
//!
//! `vietmail-desktop [--data-dir <dir>]`; the default is `%LOCALAPPDATA%\VietMail`.
#![forbid(unsafe_code)]
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use vietmail_host::{Host, HostOptions, default_data_dir};
use vietmail_ui_egui::{app, sample, texts};

fn data_dir() -> PathBuf {
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--data-dir"
            && let Some(dir) = args.next()
        {
            return PathBuf::from(dir);
        }
    }
    default_data_dir()
}

#[cfg(windows)]
fn options(dir: PathBuf) -> HostOptions {
    HostOptions::windows(dir, true)
}

#[cfg(not(windows))]
fn options(_dir: PathBuf) -> HostOptions {
    unimplemented_platform()
}

#[cfg(not(windows))]
fn unimplemented_platform() -> ! {
    eprintln!("vietmail-desktop: only Windows is supported for now");
    std::process::exit(1)
}

fn main() -> ExitCode {
    let dir = data_dir();
    if let Err(e) = std::fs::create_dir_all(&dir) {
        eprintln!("vietmail-desktop: cannot create {}: {e}", dir.display());
        return ExitCode::FAILURE;
    }
    let mut notes = Vec::new();
    match sample::seed_if_empty(&dir, app::now()) {
        Ok(true) => notes.push(format!("Đã tạo hộp thư mẫu {} (ngoại tuyến).", sample::SAMPLE_ADDRESS)),
        Ok(false) => {}
        Err(e) => {
            eprintln!("vietmail-desktop: {}", texts::error(&e));
            return ExitCode::FAILURE;
        }
    }
    let runtime = match tokio::runtime::Builder::new_multi_thread().enable_all().thread_name("vietmail-engine").build() {
        Ok(rt) => Arc::new(rt),
        Err(e) => {
            eprintln!("vietmail-desktop: {e}");
            return ExitCode::FAILURE;
        }
    };
    let host = match runtime.block_on(Host::open(options(dir))) {
        Ok(host) => Arc::new(host),
        Err(e) => {
            eprintln!("vietmail-desktop: {}", texts::error(&e));
            return ExitCode::FAILURE;
        }
    };
    for (account, e) in host.attach_errors() {
        notes.push(format!("Tài khoản {account} chưa kết nối được: {}", texts::error(e)));
    }
    let native = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default().with_title("VietMail").with_inner_size([1280.0, 800.0]),
        ..Default::default()
    };
    let rt = Arc::clone(&runtime);
    let result = eframe::run_native(
        "VietMail",
        native,
        Box::new(move |cc| Ok(Box::new(app::DesktopApp::new(cc, rt, host, notes)))),
    );
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("vietmail-desktop: {e}");
            ExitCode::FAILURE
        }
    }
}
