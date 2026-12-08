//! Content-addressed, write-once blobs: `blobs/<first 2 hex>/<remaining 62 hex>`.

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use sha2::{Digest, Sha256};
use vietmail_core_types::{EntityKind, ErrorCode};
use vietmail_ports::{BlobHash, BlobRef, INLINE_BLOB_MAX};

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

pub(crate) struct BlobStore {
    dir: PathBuf,
}

impl BlobStore {
    pub(crate) fn open(dir: PathBuf) -> Result<Self, ErrorCode> {
        fs::create_dir_all(dir.join("tmp"))?;
        Ok(Self { dir })
    }

    /// Stores `bytes`, inline when small; identical content is stored once.
    pub(crate) fn put(&self, bytes: &[u8]) -> Result<BlobRef, ErrorCode> {
        if bytes.len() <= INLINE_BLOB_MAX {
            return Ok(BlobRef::Inline { bytes: bytes.to_vec() });
        }
        let hash = BlobHash(Sha256::digest(bytes).into());
        let size = bytes.len() as u64;
        let path = self.path_of(&hash)?;
        if !path.exists() {
            self.write_new(&path, &hash, bytes)?;
        }
        Ok(BlobRef::Sha256 { hash, size })
    }

    /// Reads content back, checking size and SHA-256.
    pub(crate) fn read(&self, blob: &BlobRef) -> Result<Vec<u8>, ErrorCode> {
        match blob {
            BlobRef::Inline { bytes } => Ok(bytes.clone()),
            BlobRef::Sha256 { hash, size } => {
                let bytes = fs::read(self.path_of(hash)?).map_err(|e| match e.kind() {
                    std::io::ErrorKind::NotFound => ErrorCode::NotFound { entity: EntityKind::Blob },
                    _ => e.into(),
                })?;
                let actual: [u8; 32] = Sha256::digest(&bytes).into();
                if bytes.len() as u64 != *size || actual != hash.0 {
                    return Err(ErrorCode::StorageCorrupted);
                }
                Ok(bytes)
            }
        }
    }

    /// Removes blob files no record references, if older than `grace` (a blob written by
    /// `put` is referenced only once the caller's transaction commits).
    pub(crate) fn collect_garbage(&self, referenced: &HashSet<BlobHash>, grace: Duration) -> Result<u64, ErrorCode> {
        let now = SystemTime::now();
        let mut removed = 0;
        for shard in fs::read_dir(&self.dir)? {
            let shard = shard?;
            let shard_name = shard.file_name().to_string_lossy().into_owned();
            if shard_name.len() != 2 || !shard.file_type()?.is_dir() {
                continue;
            }
            for entry in fs::read_dir(shard.path())? {
                let entry = entry?;
                let name = format!("{shard_name}{}", entry.file_name().to_string_lossy());
                let Some(hash) = BlobHash::from_hex(&name) else { continue };
                if referenced.contains(&hash) {
                    continue;
                }
                let age = entry.metadata()?.modified().ok().and_then(|m| now.duration_since(m).ok());
                if age.is_some_and(|a| a >= grace) {
                    fs::remove_file(entry.path())?;
                    removed += 1;
                }
            }
        }
        Ok(removed)
    }

    fn path_of(&self, hash: &BlobHash) -> Result<PathBuf, ErrorCode> {
        let hex = hash.to_hex();
        let (shard, rest) = hex.split_at_checked(2).ok_or(ErrorCode::StorageCorrupted)?;
        Ok(self.dir.join(shard).join(rest))
    }

    /// temp file → fsync → rename: a blob file is either absent or complete.
    fn write_new(&self, path: &Path, hash: &BlobHash, bytes: &[u8]) -> Result<(), ErrorCode> {
        let n = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let tmp = self.dir.join("tmp").join(format!("{}.{}.{n}.tmp", hash.to_hex(), std::process::id()));
        {
            let mut f = File::create(&tmp)?;
            f.write_all(bytes)?;
            f.sync_all()?;
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        if let Err(e) = fs::rename(&tmp, path) {
            let _ = fs::remove_file(&tmp);
            // Someone else stored the same content meanwhile: that is the same blob.
            if !path.exists() {
                return Err(e.into());
            }
        }
        Ok(())
    }
}
