//! Shell-free JSON protocol for the locally installed Vietnamese proofing executable.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;
use vietmail_core_types::{ErrorCode, LimitKind, PlatformService, RequiredCapability};
use vietmail_ports::{SpellChecker, SpellDiagnostic};

/// Optional configuration in the VietMail data directory.
pub const SPELL_CHECKER_FILE: &str = "spell-checker.json";

const MAX_PAYLOAD: usize = 256 * 1024;
const LIMIT: ErrorCode = ErrorCode::LimitExceeded { limit: LimitKind::SpellCheckSize };
const MISSING: ErrorCode = ErrorCode::CapabilityMissing { capability: RequiredCapability::SpellChecker };
const FAILED: ErrorCode = ErrorCode::PlatformFailure { service: PlatformService::SpellChecker };

/// Runs the configured checker with one request and one response per process.
#[derive(Debug)]
pub struct ProcessSpellChecker {
    executable: PathBuf,
    timeout: Duration,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    executable: PathBuf,
    #[serde(default = "default_timeout_ms")]
    timeout_ms: u64,
}

const fn default_timeout_ms() -> u64 {
    2_000
}

#[derive(Serialize)]
struct CheckRequest<'a> {
    locale: &'a str,
    text: &'a str,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "snake_case")]
enum OffsetUnit {
    #[default]
    Utf8Bytes,
    UnicodeScalars,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CheckResponse {
    #[serde(default)]
    offset_unit: OffsetUnit,
    diagnostics: Vec<SpellDiagnostic>,
}

impl ProcessSpellChecker {
    /// Reads the local configuration. A missing file leaves proofing disabled.
    ///
    /// # Errors
    /// I/O errors or `storage_corrupted` for invalid configuration.
    pub fn load(path: &Path) -> Result<Option<Self>, ErrorCode> {
        let bytes = match fs::read(path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let Config { executable, timeout_ms } =
            serde_json::from_slice(&bytes).map_err(|_| ErrorCode::StorageCorrupted)?;
        if !executable.is_absolute()
            || !crate::suite_apps::is_program(&executable)
            || !(1..=10_000).contains(&timeout_ms)
        {
            return Err(ErrorCode::StorageCorrupted);
        }
        Ok(Some(Self { executable, timeout: Duration::from_millis(timeout_ms) }))
    }

    /// The configured `vs-proof-vi` executable.
    #[must_use]
    pub fn executable(&self) -> &Path {
        &self.executable
    }

    async fn run(&self, request: &[u8]) -> Result<Vec<u8>, ErrorCode> {
        let mut cmd = Command::new(&self.executable);
        cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).kill_on_drop(true);
        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW for console executables.
        let mut child = cmd.spawn().map_err(|_| MISSING)?;
        let mut stdin = child.stdin.take().ok_or(FAILED)?;
        let stdout = child.stdout.take().ok_or(FAILED)?;
        let exchange = async {
            let write = async move {
                stdin.write_all(request).await.map_err(|_| FAILED)?;
                stdin.shutdown().await.map_err(|_| FAILED)
            };
            let read = async move {
                let mut response = Vec::new();
                stdout.take(MAX_PAYLOAD as u64 + 1).read_to_end(&mut response).await.map_err(|_| FAILED)?;
                if response.len() > MAX_PAYLOAD {
                    return Err(LIMIT);
                }
                Ok(response)
            };
            let wait = async {
                if !child.wait().await.map_err(|_| FAILED)?.success() {
                    return Err(FAILED);
                }
                Ok(())
            };
            let ((), response, ()) = tokio::try_join!(write, read, wait)?;
            Ok(response)
        };
        tokio::time::timeout(self.timeout, exchange).await.map_err(|_| FAILED)?
    }
}

impl SpellChecker for ProcessSpellChecker {
    fn check(&self, text: &str, locale: &str) -> Result<Vec<SpellDiagnostic>, ErrorCode> {
        if text.len().saturating_add(locale.len()) > MAX_PAYLOAD {
            return Err(LIMIT);
        }
        let request = serde_json::to_vec(&CheckRequest { locale, text }).map_err(|_| FAILED)?;
        if request.len() > MAX_PAYLOAD {
            return Err(LIMIT);
        }
        // The port is synchronous and can be called from within another Tokio runtime.
        let output = std::thread::scope(|scope| {
            std::thread::Builder::new()
                .spawn_scoped(scope, || {
                    let runtime =
                        tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|_| FAILED)?;
                    let result = runtime.block_on(self.run(&request));
                    // On Windows, a descendant that inherited a pipe can keep Tokio's blocking
                    // I/O worker alive even after the direct child is killed.
                    runtime.shutdown_background();
                    result
                })
                .map_err(|_| FAILED)?
                .join()
                .map_err(|_| FAILED)?
        })?;
        parse_response(&output, text)
    }
}

fn parse_response(output: &[u8], text: &str) -> Result<Vec<SpellDiagnostic>, ErrorCode> {
    let CheckResponse { offset_unit, mut diagnostics } = serde_json::from_slice(output).map_err(|_| FAILED)?;
    if matches!(offset_unit, OffsetUnit::UnicodeScalars) {
        let offsets: Vec<usize> = text.char_indices().map(|(i, _)| i).chain(std::iter::once(text.len())).collect();
        for diagnostic in &mut diagnostics {
            diagnostic.span.start = *offsets.get(diagnostic.span.start).ok_or(FAILED)?;
            diagnostic.span.end = *offsets.get(diagnostic.span.end).ok_or(FAILED)?;
        }
    }
    if diagnostics.iter().any(|d| {
        d.span.start > d.span.end || !text.is_char_boundary(d.span.start) || !text.is_char_boundary(d.span.end)
    }) {
        return Err(FAILED);
    }
    Ok(diagnostics)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use vietmail_ports::TextSpan;

    #[test]
    fn byte_spans_default_to_utf8_and_must_land_on_character_boundaries() {
        let response = |start, end| {
            json!({"diagnostics":[
                {"tier":"tone_diacritic", "span": {"start":start, "end":end}, "suggestions":["quyết"]}
            ]})
            .to_string()
        };
        let text = "quyêt";
        let valid = parse_response(response(0, text.len()).as_bytes(), text).unwrap();
        assert_eq!(valid.first().unwrap().span, TextSpan { start: 0, end: text.len() });
        assert_eq!(parse_response(response(0, 4).as_bytes(), text), Err(FAILED), "inside ê");
        assert_eq!(parse_response(response(5, 3).as_bytes(), text), Err(FAILED), "reversed");
        assert_eq!(parse_response(response(0, 99).as_bytes(), text), Err(FAILED), "out of bounds");
    }

    #[test]
    fn limits_and_executable_path_are_validated_on_load() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join(SPELL_CHECKER_FILE);
        assert!(ProcessSpellChecker::load(&config).unwrap().is_none());
        let executable = dir.path().join("vs-proof-vi.exe");
        fs::write(&config, json!({"executable": executable, "timeout_ms": 10001}).to_string()).unwrap();
        assert!(matches!(ProcessSpellChecker::load(&config), Err(ErrorCode::StorageCorrupted)));
        fs::write(&config, json!({"executable": "relative.exe"}).to_string()).unwrap();
        assert!(matches!(ProcessSpellChecker::load(&config), Err(ErrorCode::StorageCorrupted)));
        fs::write(&config, json!({"executable": executable}).to_string()).unwrap();
        assert_eq!(ProcessSpellChecker::load(&config).unwrap().unwrap().timeout, Duration::from_secs(2));
    }
}
