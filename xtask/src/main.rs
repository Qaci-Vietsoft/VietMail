//! Repository tasks. Run as `cargo xtask <task>`.
//!
//! - `layers`: enforce the one-way layering of the workspace and `#![forbid(unsafe_code)]` in
//!   L0–L4 (see `layers.rs`).
#![forbid(unsafe_code)]

mod layers;

use std::process::{Command, ExitCode};

fn main() -> ExitCode {
    let task = std::env::args().nth(1);
    let result = match task.as_deref() {
        Some("layers") => run_layers(),
        _ => Err("usage: cargo xtask layers".to_owned()),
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

fn run_layers() -> Result<String, String> {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned());
    let output = Command::new(cargo)
        .args(["metadata", "--no-deps", "--format-version", "1"])
        .output()
        .map_err(|e| format!("cannot run cargo metadata: {e}"))?;
    if !output.status.success() {
        return Err(format!("cargo metadata failed: {}", String::from_utf8_lossy(&output.stderr)));
    }
    let meta: serde_json::Value =
        serde_json::from_slice(&output.stdout).map_err(|e| format!("cannot read cargo metadata: {e}"))?;
    let krates = layers::model_from_metadata(&meta, |path| std::fs::read_to_string(path).ok())?;
    let errors = layers::check(&krates);
    if errors.is_empty() {
        Ok(format!("layers: OK ({} crates, dependencies point downward, L0-L4 forbid unsafe)", krates.len()))
    } else {
        Err(format!("layers: {} violation(s)\n  {}", errors.len(), errors.join("\n  ")))
    }
}
