//! Repository tasks. Run as `cargo xtask <task>`.
//!
//! - `layers`: enforce the one-way layering of the workspace and `#![forbid(unsafe_code)]` in
//!   L0–L4 (see `layers.rs`).
//! - `release-check [--output]`: verify the Windows package inputs and optionally write a preview.
#![forbid(unsafe_code)]

mod layers;
mod release_check;

use std::process::{Command, ExitCode};

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let result = match args.as_slice() {
        [task] if task == "layers" => metadata().and_then(|meta| run_layers(&meta)),
        [task] if task == "release-check" => check_release(false),
        [task, output] if task == "release-check" && output == "--output" => check_release(true),
        _ => Err("usage: cargo xtask layers | release-check [--output]".to_owned()),
    };
    match result {
        Ok(msg) => {
            println!("{msg}");
            ExitCode::SUCCESS
        }
        Err(msg) => {
            eprintln!("{msg}");
            ExitCode::FAILURE
        }
    }
}

fn check_release(output: bool) -> Result<String, String> {
    let meta = metadata()?;
    let layers = run_layers(&meta)?;
    let release = release_check::run(&meta, output)?;
    Ok(format!("{layers}\n{release}"))
}

fn metadata() -> Result<serde_json::Value, String> {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned());
    let output = Command::new(cargo)
        .args(["metadata", "--no-deps", "--format-version", "1"])
        .output()
        .map_err(|e| format!("cannot run cargo metadata: {e}"))?;
    if !output.status.success() {
        return Err(format!("cargo metadata failed: {}", String::from_utf8_lossy(&output.stderr)));
    }
    serde_json::from_slice(&output.stdout).map_err(|e| format!("cannot read cargo metadata: {e}"))
}

fn run_layers(meta: &serde_json::Value) -> Result<String, String> {
    let krates = layers::model_from_metadata(meta, |path| std::fs::read_to_string(path).ok())?;
    let errors = layers::check(&krates);
    if errors.is_empty() {
        Ok(format!("layers: OK ({} crates, dependencies point downward, L0-L4 forbid unsafe)", krates.len()))
    } else {
        Err(format!("layers: {} violation(s)\n  {}", errors.len(), errors.join("\n  ")))
    }
}
