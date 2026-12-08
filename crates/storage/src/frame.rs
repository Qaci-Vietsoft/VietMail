//! On-disk framing of the append-only log (pure encode / streaming decode, no file handling).
//!
//! ```text
//! file   := header txn*
//! header := "VMLOG\0\r\n" (8) | format_version u32 LE | reserved u32 (0)
//! txn    := record+ commit
//! record := kind=1 u8 | len u32 LE | payload[len]              (payload: one JSON log record)
//! commit := kind=2 u8 | len=16 u32 LE | seq u64 LE | count u32 LE | crc32 u32 LE
//! ```
//!
//! `crc32` covers every byte of the transaction's record frames; `seq` counts transactions from 1.
//! A transaction counts only if its commit frame is complete and all three fields match. The
//! first frame that fails any check ends the valid log: everything after it is a torn tail.

use std::io::Read;

use vietmail_core_types::ErrorCode;

pub(crate) const MAGIC: [u8; 8] = *b"VMLOG\0\r\n";
/// Current on-disk format. Bump with a migration when the framing or record schema changes.
pub(crate) const FORMAT_VERSION: u32 = 1;
pub(crate) const HEADER_LEN: usize = 16;
/// Largest record accepted; anything larger is treated as corruption, never allocated.
pub(crate) const MAX_RECORD_LEN: u32 = 64 * 1024 * 1024;

const KIND_RECORD: u8 = 1;
const KIND_COMMIT: u8 = 2;
const FRAME_HEADER_LEN: usize = 5;
const COMMIT_PAYLOAD_LEN: u32 = 16;

/// The header of a fresh log.
pub(crate) fn header() -> [u8; HEADER_LEN] {
    let mut h = [0u8; HEADER_LEN];
    for (dst, src) in h.iter_mut().zip(MAGIC.iter().chain(FORMAT_VERSION.to_le_bytes().iter())) {
        *dst = *src;
    }
    h
}

/// What the first bytes of a log file say.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum HeaderState {
    /// A valid header of the supported version.
    Valid,
    /// Empty, or a torn prefix of our own header (crash while creating the file): safe to
    /// initialise.
    Uninitialised,
}

/// Classifies the first bytes of a log (at most [`HEADER_LEN`] of them).
///
/// # Errors
/// `storage_format_unsupported` for a newer version, `storage_corrupted` for anything that is not
/// our header: such a file is never overwritten.
pub(crate) fn check_header(prefix: &[u8]) -> Result<HeaderState, ErrorCode> {
    let expected = header();
    if prefix.len() < HEADER_LEN {
        return if expected.starts_with(prefix) {
            Ok(HeaderState::Uninitialised)
        } else {
            Err(ErrorCode::StorageCorrupted)
        };
    }
    let (magic, rest) = prefix.split_at_checked(MAGIC.len()).ok_or(ErrorCode::StorageCorrupted)?;
    if magic != MAGIC {
        return Err(ErrorCode::StorageCorrupted);
    }
    let version = le_u32(rest).ok_or(ErrorCode::StorageCorrupted)?;
    match version {
        FORMAT_VERSION => Ok(HeaderState::Valid),
        v if v > FORMAT_VERSION => Err(ErrorCode::StorageFormatUnsupported { found: v, supported: FORMAT_VERSION }),
        _ => Err(ErrorCode::StorageCorrupted),
    }
}

/// Encodes one transaction (records + commit).
///
/// # Errors
/// `limit_exceeded { record_size }` when a record is larger than [`MAX_RECORD_LEN`].
pub(crate) fn encode_txn(seq: u64, records: &[Vec<u8>]) -> Result<Vec<u8>, ErrorCode> {
    let too_big = ErrorCode::LimitExceeded { limit: vietmail_core_types::LimitKind::RecordSize };
    let count = u32::try_from(records.len()).map_err(|_| too_big.clone())?;
    let mut out = Vec::new();
    for payload in records {
        let len = u32::try_from(payload.len()).ok().filter(|l| *l <= MAX_RECORD_LEN).ok_or_else(|| too_big.clone())?;
        out.push(KIND_RECORD);
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(payload);
    }
    let crc = crc32fast::hash(&out);
    out.push(KIND_COMMIT);
    out.extend_from_slice(&COMMIT_PAYLOAD_LEN.to_le_bytes());
    out.extend_from_slice(&seq.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&crc.to_le_bytes());
    Ok(out)
}

/// Result of scanning a log body.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct ScanOutcome {
    /// Bytes after the header that belong to committed transactions.
    pub valid_body_len: u64,
    /// Sequence number of the last committed transaction (0 if none).
    pub last_seq: u64,
    /// Whether bytes after the last commit were dropped.
    pub torn_tail: bool,
}

/// Reads transactions from `reader` (positioned after the header), handing each committed one
/// to `on_txn` in order. Stops at the first invalid frame or at end of input.
///
/// # Errors
/// Only what `on_txn` returns, or an I/O error other than an early end of file.
pub(crate) fn scan(
    reader: &mut impl Read,
    mut on_txn: impl FnMut(Vec<Vec<u8>>) -> Result<(), ErrorCode>,
) -> Result<ScanOutcome, ErrorCode> {
    let mut outcome = ScanOutcome { valid_body_len: 0, last_seq: 0, torn_tail: false };
    let mut offset: u64 = 0;
    let mut pending: Vec<Vec<u8>> = Vec::new();
    let mut crc = crc32fast::Hasher::new();

    loop {
        let mut fh = [0u8; FRAME_HEADER_LEN];
        match read_full(reader, &mut fh)? {
            0 => {
                outcome.torn_tail = !pending.is_empty();
                return Ok(outcome);
            }
            FRAME_HEADER_LEN => {}
            _ => break,
        }
        let [kind, l0, l1, l2, l3] = fh;
        let len = u32::from_le_bytes([l0, l1, l2, l3]);
        match kind {
            KIND_RECORD if len <= MAX_RECORD_LEN => {
                let mut payload = Vec::new();
                reader.take(u64::from(len)).read_to_end(&mut payload)?;
                if payload.len() != len as usize {
                    break;
                }
                crc.update(&fh);
                crc.update(&payload);
                pending.push(payload);
                offset += FRAME_HEADER_LEN as u64 + u64::from(len);
            }
            KIND_COMMIT if len == COMMIT_PAYLOAD_LEN => {
                let mut body = [0u8; COMMIT_PAYLOAD_LEN as usize];
                if read_full(reader, &mut body)? != body.len() {
                    break;
                }
                let (seq_bytes, rest) = body.split_at(8);
                let (count_bytes, crc_bytes) = rest.split_at(4);
                let (Some(seq), Some(count), Some(stored_crc)) =
                    (le_u64(seq_bytes), le_u32(count_bytes), le_u32(crc_bytes))
                else {
                    break;
                };
                let computed = std::mem::replace(&mut crc, crc32fast::Hasher::new()).finalize();
                let valid = !pending.is_empty()
                    && Some(seq) == outcome.last_seq.checked_add(1)
                    && usize::try_from(count).ok() == Some(pending.len())
                    && stored_crc == computed;
                if !valid {
                    break;
                }
                on_txn(std::mem::take(&mut pending))?;
                offset += FRAME_HEADER_LEN as u64 + u64::from(COMMIT_PAYLOAD_LEN);
                outcome.valid_body_len = offset;
                outcome.last_seq = seq;
            }
            _ => break,
        }
    }
    outcome.torn_tail = true;
    Ok(outcome)
}

/// Reads until `buf` is full or input ends; returns how many bytes were read.
fn read_full(reader: &mut impl Read, buf: &mut [u8]) -> Result<usize, ErrorCode> {
    let mut filled = 0;
    while let Some(rest) = buf.get_mut(filled..) {
        if rest.is_empty() {
            break;
        }
        match reader.read(rest) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(filled)
}

fn le_u32(b: &[u8]) -> Option<u32> {
    b.get(..4)?.try_into().ok().map(u32::from_le_bytes)
}

fn le_u64(b: &[u8]) -> Option<u64> {
    b.get(..8)?.try_into().ok().map(u64::from_le_bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn collect(body: &[u8]) -> (Vec<Vec<Vec<u8>>>, ScanOutcome) {
        let mut txns = Vec::new();
        let out = scan(&mut &body[..], |t| {
            txns.push(t);
            Ok(())
        })
        .unwrap();
        (txns, out)
    }

    fn two_txns() -> (Vec<u8>, usize) {
        let mut body = encode_txn(1, &[b"a".to_vec(), b"bb".to_vec()]).unwrap();
        let first = body.len();
        body.extend(encode_txn(2, &[b"ccc".to_vec()]).unwrap());
        (body, first)
    }

    #[test]
    fn header_round_trips_and_is_classified() {
        assert_eq!(check_header(&header()), Ok(HeaderState::Valid));
        assert_eq!(check_header(&[]), Ok(HeaderState::Uninitialised));
        assert_eq!(check_header(&header()[..5]), Ok(HeaderState::Uninitialised));
        assert_eq!(check_header(b"MZ\x90\0"), Err(ErrorCode::StorageCorrupted));
        let mut newer = header();
        newer[8] = 9;
        assert_eq!(check_header(&newer), Err(ErrorCode::StorageFormatUnsupported { found: 9, supported: 1 }));
    }

    #[test]
    fn committed_transactions_are_returned_in_order() {
        let (body, _) = two_txns();
        let (txns, out) = collect(&body);
        assert_eq!(txns, vec![vec![b"a".to_vec(), b"bb".to_vec()], vec![b"ccc".to_vec()]]);
        assert_eq!(out, ScanOutcome { valid_body_len: body.len() as u64, last_seq: 2, torn_tail: false });
    }

    #[test]
    fn every_truncation_point_keeps_exactly_the_complete_transactions() {
        let (body, first) = two_txns();
        for cut in 0..body.len() {
            let (txns, out) = collect(&body[..cut]);
            let expected = usize::from(cut >= first);
            assert_eq!(txns.len(), expected, "cut at {cut}");
            assert_eq!(out.valid_body_len, if expected == 1 { first as u64 } else { 0 });
            assert_eq!(out.torn_tail, cut != 0 && cut != first);
        }
    }

    #[test]
    fn a_flipped_byte_invalidates_its_transaction_and_everything_after() {
        let (body, first) = two_txns();
        for i in 0..body.len() {
            let mut bad = body.clone();
            bad[i] ^= 0x40;
            let (txns, out) = collect(&bad);
            if i < first {
                assert!(txns.is_empty(), "flip at {i}");
            } else {
                assert_eq!(txns.len(), 1, "flip at {i}");
            }
            assert!(out.torn_tail);
        }
    }

    #[test]
    fn out_of_sequence_and_empty_commits_are_rejected() {
        let skipped = encode_txn(2, &[b"x".to_vec()]).unwrap();
        assert!(collect(&skipped).0.is_empty());
        let empty = encode_txn(1, &[]).unwrap();
        assert!(collect(&empty).0.is_empty());
    }

    #[test]
    fn an_absurd_length_is_never_allocated() {
        let mut body = vec![KIND_RECORD];
        body.extend_from_slice(&u32::MAX.to_le_bytes());
        let (txns, out) = collect(&body);
        assert!(txns.is_empty());
        assert!(out.torn_tail);
    }

    #[test]
    fn oversized_records_are_refused_when_encoding() {
        let big = vec![0u8; MAX_RECORD_LEN as usize + 1];
        assert!(matches!(encode_txn(1, &[big]), Err(ErrorCode::LimitExceeded { .. })));
    }
}
