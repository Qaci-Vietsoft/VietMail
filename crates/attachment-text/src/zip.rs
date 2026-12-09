//! Just enough of ZIP to read named entries of an Office Open XML file: the central directory,
//! stored and deflated entries, an output limit per attachment, and refusal of encrypted
//! entries.

use crate::{Budget, over_limit, unreadable};
use vietmail_core_types::ErrorCode;

const EOCD: u32 = 0x0605_4b50;
const CENTRAL: u32 = 0x0201_4b50;
const LOCAL: u32 = 0x0403_4b50;
/// Entries listed at most.
const MAX_ENTRIES: usize = 65_536;

fn u16_at(b: &[u8], at: usize) -> Option<usize> {
    Some(usize::from(u16::from_le_bytes([*b.get(at)?, *b.get(at + 1)?])))
}

fn u32_at(b: &[u8], at: usize) -> Option<usize> {
    let v = u32::from_le_bytes([*b.get(at)?, *b.get(at + 1)?, *b.get(at + 2)?, *b.get(at + 3)?]);
    usize::try_from(v).ok()
}

fn sig_at(b: &[u8], at: usize) -> Option<u32> {
    u32_at(b, at).and_then(|v| u32::try_from(v).ok())
}

/// One central directory entry.
pub(crate) struct Entry {
    pub(crate) name: String,
    flags: usize,
    method: usize,
    compressed: usize,
    local: usize,
}

/// The entries of the archive.
pub(crate) fn entries(b: &[u8]) -> Result<Vec<Entry>, ErrorCode> {
    // The end record sits in the last 64 KiB + 22 bytes (its comment is at most 64 KiB).
    let from = b.len().saturating_sub(65_535 + 22);
    let eocd = (from..b.len().saturating_sub(21)).rev().find(|&at| sig_at(b, at) == Some(EOCD)).ok_or_else(unreadable)?;
    let count = u16_at(b, eocd + 10).ok_or_else(unreadable)?.min(MAX_ENTRIES);
    let mut at = u32_at(b, eocd + 16).ok_or_else(unreadable)?;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        if sig_at(b, at) != Some(CENTRAL) {
            return Err(unreadable());
        }
        let field = |off: usize| u16_at(b, at + off).ok_or_else(unreadable);
        let (name_len, extra_len, comment_len) = (field(28)?, field(30)?, field(32)?);
        let name_bytes = b.get(at + 46..at + 46 + name_len).ok_or_else(unreadable)?;
        out.push(Entry {
            name: String::from_utf8_lossy(name_bytes).into_owned(),
            flags: field(8)?,
            method: field(10)?,
            compressed: u32_at(b, at + 20).ok_or_else(unreadable)?,
            local: u32_at(b, at + 42).ok_or_else(unreadable)?,
        });
        at = at + 46 + name_len + extra_len + comment_len;
    }
    Ok(out)
}

/// The content of `entry`, counted against the budget.
pub(crate) fn read(b: &[u8], entry: &Entry, budget: &mut Budget) -> Result<Vec<u8>, ErrorCode> {
    budget.check()?;
    if entry.flags & 1 != 0 {
        // Traditional or AES encryption: a password-protected archive.
        return Err(unreadable());
    }
    if sig_at(b, entry.local) != Some(LOCAL) {
        return Err(unreadable());
    }
    let name_len = u16_at(b, entry.local + 26).ok_or_else(unreadable)?;
    let extra_len = u16_at(b, entry.local + 28).ok_or_else(unreadable)?;
    let start = entry.local + 30 + name_len + extra_len;
    let data = b.get(start..start.saturating_add(entry.compressed)).ok_or_else(unreadable)?;
    let room = budget.inflate_room();
    let out = match entry.method {
        0 if data.len() <= room => data.to_vec(),
        0 => return Err(over_limit()),
        8 => miniz_oxide::inflate::decompress_to_vec_with_limit(data, room)
            .map_err(|e| if matches!(e.status, miniz_oxide::inflate::TINFLStatus::HasMoreOutput) { over_limit() } else { unreadable() })?,
        _ => return Err(unreadable()),
    };
    budget.spend(out.len());
    budget.check()?;
    Ok(out)
}

/// The content of the entry called `name`, if the archive has one.
pub(crate) fn file(b: &[u8], entries: &[Entry], name: &str, budget: &mut Budget) -> Result<Option<Vec<u8>>, ErrorCode> {
    match entries.iter().find(|e| e.name == name) {
        Some(e) => read(b, e, budget).map(Some),
        None => Ok(None),
    }
}
