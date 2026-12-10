//! `vietmail-desktop`: opens the data directory (seeding the sample mailbox on first run) and
//! shows the window at once, while the engine starts with background sync on another thread;
//! when V-Launcher started it, the launch code is exchanged for a V-Eco session afterwards, in
//! the background, so the mailbox never waits on the network.
//!
//! `vietmail-desktop [--data-dir <dir>] [--renderer glow|wgpu]`; the default data directory is
//! the V-Launcher's `FECO_APP_DATA_DIR`, else `%LOCALAPPDATA%\VietMail`. It also holds the
//! window preferences (`ui-prefs.json`) and the S/MIME root certificates (`trust-anchors\`).
//! The renderer can also be set with `VIETMAIL_RENDERER`.
//!
//! Renderer: `wgpu` (when built with the `wgpu` feature) if a GPU adapter is found and the session
//! is not Remote Desktop; otherwise `glow` (OpenGL), which also runs on VMs and over RDP.
#![forbid(unsafe_code)]
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use vietmail_host::{Host, HostOptions, default_data_dir};
use vietmail_ui_egui::{app, sample, startup, texts, veco};

/// The value after `--<name>` on the command line.
fn arg(name: &str) -> Option<String> {
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == name {
            return args.next();
        }
    }
    None
}

fn data_dir() -> PathBuf {
    arg("--data-dir").map_or_else(default_data_dir, PathBuf::from)
}

/// A Remote Desktop session (`SESSIONNAME` is `RDP-Tcp#n` there, `Console` locally).
fn remote_desktop() -> bool {
    std::env::var("SESSIONNAME").is_ok_and(|s| s.to_ascii_uppercase().starts_with("RDP-"))
}

#[cfg(feature = "wgpu")]
fn gpu_adapter(runtime: &tokio::runtime::Runtime) -> bool {
    use eframe::wgpu;
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    runtime.block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default())).is_ok()
}

fn renderer(runtime: &tokio::runtime::Runtime) -> eframe::Renderer {
    let asked = arg("--renderer").or_else(|| std::env::var("VIETMAIL_RENDERER").ok()).map(|r| r.to_ascii_lowercase());
    if asked.as_deref() == Some("glow") || remote_desktop() {
        return eframe::Renderer::Glow;
    }
    #[cfg(feature = "wgpu")]
    if gpu_adapter(runtime) {
        return eframe::Renderer::Wgpu;
    }
    let _ = runtime;
    if asked.as_deref() == Some("wgpu") {
        eprintln!("vietmail-desktop: wgpu unavailable (no GPU adapter or not built with it); using glow");
    }
    eframe::Renderer::Glow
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
    let runtime = match tokio::runtime::Builder::new_multi_thread().enable_all().thread_name("vietmail-engine").build()
    {
        Ok(rt) => Arc::new(rt),
        Err(e) => {
            eprintln!("vietmail-desktop: {e}");
            return ExitCode::FAILURE;
        }
    };
    // The window opens at once; the host (store, engine, accounts) opens on another thread
    // behind "Đang mở hộp thư…". The V-Launcher sign-in follows once the mailbox shows.
    let veco = veco::VecoState::at_launch(|key| std::env::var_os(key));
    let open_rt = Arc::clone(&runtime);
    let open_dir = dir.clone();
    let open = move || open_rt.block_on(Host::open_without_feco(options(open_dir)));
    let native = eframe::NativeOptions {
        renderer: renderer(&runtime),
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("VietMail")
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([960.0, 640.0]),
        ..Default::default()
    };
    let rt = Arc::clone(&runtime);
    let result = eframe::run_native(
        "VietMail",
        native,
        Box::new(move |cc| Ok(Box::new(startup::Startup::new(cc, rt, dir, notes, veco, open)))),
    );
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("vietmail-desktop: {e}");
            ExitCode::FAILURE
        }
    }
}
