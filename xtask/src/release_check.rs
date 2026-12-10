//! Preflight for the F-Launcher Windows package. Hash the files slated for the ZIP;
//! the publisher will generate and sign TUF metadata for the final ZIP.

use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

const DESKTOP: &str = "vietmail-desktop.exe";
const BINARIES: [&str; 3] = [DESKTOP, "vietmail-cli.exe", "vietmail-mcp.exe"];
const FONT_LICENSE: &str = "OFL-be-vietnam-pro.txt";
const APP_MANIFEST: &str = "f-app.toml";
const PREVIEW: &str = "release-manifest-preview.json";

pub fn run(meta: &Value, output: bool) -> Result<String, String> {
    let root = Path::new(meta["workspace_root"].as_str().ok_or("metadata has no workspace root")?);
    let target = Path::new(meta["target_directory"].as_str().ok_or("metadata has no target directory")?);
    let (arch, machine) = match std::env::consts::ARCH {
        "x86_64" => ("x64", 0x8664),
        "aarch64" => ("arm64", 0xaa64),
        other => return Err(format!("release-check: unsupported Windows architecture {other}")),
    };
    let version = meta["packages"]
        .as_array()
        .and_then(|packages| packages.iter().find(|p| p["name"] == "vietmail-ui-egui"))
        .and_then(|p| p["version"].as_str())
        .ok_or("metadata has no desktop version")?;
    let preview = package_preview(root, &target.join("release"), version, arch, machine)?;
    let mut message = format!("release-check: OK (Windows {arch}, 3 executables, {APP_MANIFEST}, {FONT_LICENSE})");
    if output {
        let path = target.join(PREVIEW);
        let mut bytes = serde_json::to_vec_pretty(&preview).map_err(|e| e.to_string())?;
        bytes.push(b'\n');
        fs::write(&path, bytes).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
        message.push_str(&format!("\nrelease-check: wrote unsigned preview to {}", path.display()));
    }
    Ok(message)
}

fn package_preview(root: &Path, release: &Path, version: &str, arch: &str, machine: u16) -> Result<Value, String> {
    let mut files = Map::new();
    for name in BINARIES {
        let path = release.join(name);
        let file = file_details(&path, |file| check_pe(file, machine))?;
        files.insert(name.into(), file);
    }
    let app_manifest = root.join(APP_MANIFEST);
    files.insert(
        APP_MANIFEST.into(),
        file_details(&app_manifest, |file| validate_app_manifest(file, version, arch))?,
    );
    let notice = root.join("crates/ui-egui/assets/fonts").join(FONT_LICENSE);
    files.insert(
        FONT_LICENSE.into(),
        file_details(&notice, |file| {
            let mut text = String::new();
            file.read_to_string(&mut text)?;
            if !text.contains("SIL OPEN FONT LICENSE") || !text.contains("Be Vietnam Pro") {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "expected the Be Vietnam Pro OFL notice"));
            }
            Ok(())
        })?,
    );
    Ok(json!({
        "schema_version": 1,
        "manifest": {
            "id": "vietmail",
            "name": "VietMail",
            "version": version,
            "platforms": [{"os": "windows", "arch": arch, "entry": DESKTOP}],
        },
        "package_files": files,
    }))
}

fn file_details(path: &Path, validate: impl FnOnce(&mut File) -> io::Result<()>) -> Result<Value, String> {
    let error = |e: io::Error| format!("release-check: {}: {e}", path.display());
    let mut file = File::open(path).map_err(error)?;
    validate(&mut file).map_err(error)?;
    file.rewind().map_err(error)?;
    let mut hash = Sha256::new();
    let length = io::copy(&mut file, &mut hash).map_err(error)?;
    Ok(json!({"length": length, "hashes": {"sha256": format!("{:x}", hash.finalize())}}))
}

fn validate_app_manifest(file: &mut File, version: &str, arch: &str) -> io::Result<()> {
    let mut text = String::new();
    file.read_to_string(&mut text)?;
    let required = [
        ("id = \"vietmail\"", "expected id = \"vietmail\" in f-app.toml"),
        (&format!("version = \"{version}\""), "f-app.toml version must match Cargo.toml"),
        ("os = \"windows\"", "expected os = \"windows\" in f-app.toml"),
        (&format!("arch = \"{arch}\""), "expected matching arch in f-app.toml"),
        (&format!("entry = \"{DESKTOP}\""), "expected entry = \"vietmail-desktop.exe\" in f-app.toml"),
        ("privacy_policy = \"https://", "expected https:// privacy_policy in f-app.toml"),
    ];
    for (needle, reason) in required {
        if !text.contains(needle) {
            return Err(io::Error::new(io::ErrorKind::InvalidData, reason));
        }
    }
    Ok(())
}

fn check_pe(file: &mut File, machine: u16) -> io::Result<()> {
    let invalid =
        || io::Error::new(io::ErrorKind::InvalidData, "expected a Windows PE executable for this architecture");
    let mut magic = [0; 2];
    file.read_exact(&mut magic)?;
    if magic != *b"MZ" {
        return Err(invalid());
    }
    let mut offset = [0; 4];
    file.seek(SeekFrom::Start(0x3c))?;
    file.read_exact(&mut offset)?;
    file.seek(SeekFrom::Start(u64::from(u32::from_le_bytes(offset))))?;
    let mut signature = [0; 4];
    file.read_exact(&mut signature)?;
    file.read_exact(&mut magic)?;
    if signature != *b"PE\0\0" || u16::from_le_bytes(magic) != machine {
        return Err(invalid());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_hash_and_length_match_the_tuf_digest_shape() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("input.txt");
        assert!(file_details(&path, |_| Ok(())).unwrap_err().contains("input.txt"));
        fs::write(&path, b"abc").unwrap();
        assert_eq!(
            file_details(&path, |_| Ok(())).unwrap(),
            json!({
                "length": 3,
                "hashes": {"sha256": "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"},
            })
        );
        assert!(file_details(&path, |file| check_pe(file, 0x8664)).is_err());
    }

    #[test]
    fn app_manifest_check_matches_workspace_file_and_rejects_wrong_version() {
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().join(APP_MANIFEST);
        assert!(file_details(&manifest, |file| validate_app_manifest(file, env!("CARGO_PKG_VERSION"), "x64")).is_ok());
        assert!(file_details(&manifest, |file| validate_app_manifest(file, "9.9.9", "x64")).is_err());
    }
}
