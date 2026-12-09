//! Whether an archive is password-protected (ZIP, RAR 4, RAR 5, 7z), read from its headers.
//!
//! Every read is bounds-checked and every walk is bounded: the input is a hostile attachment.
//! Nothing is decompressed or decrypted.

/// Blocks walked at most in a RAR archive.
const MAX_RAR_BLOCKS: usize = 65_536;

const RAR4_SIGNATURE: &[u8] = b"Rar!\x1A\x07\x00";
const RAR5_SIGNATURE: &[u8] = b"Rar!\x1A\x07\x01\x00";
const SEVEN_ZIP_SIGNATURE: &[u8] = b"7z\xBC\xAF\x27\x1C";

/// The archive formats recognised by magic bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ArchiveFormat {
    Zip,
    Rar4,
    Rar5,
    SevenZip,
}

impl ArchiveFormat {
    /// The format of `bytes`, by signature.
    pub(crate) fn sniff(bytes: &[u8]) -> Option<Self> {
        if bytes.starts_with(b"PK\x03\x04") || bytes.starts_with(b"PK\x05\x06") {
            Some(Self::Zip)
        } else if bytes.starts_with(RAR5_SIGNATURE) {
            Some(Self::Rar5)
        } else if bytes.starts_with(RAR4_SIGNATURE) {
            Some(Self::Rar4)
        } else if bytes.starts_with(SEVEN_ZIP_SIGNATURE) {
            Some(Self::SevenZip)
        } else {
            None
        }
    }
}

/// Some entry (or the header block itself) of the archive is encrypted.
pub(crate) fn is_encrypted(format: ArchiveFormat, bytes: &[u8]) -> bool {
    match format {
        ArchiveFormat::Zip => zip_encrypted(bytes),
        ArchiveFormat::Rar4 => rar4_encrypted(bytes),
        ArchiveFormat::Rar5 => rar5_encrypted(bytes),
        ArchiveFormat::SevenZip => seven_zip_encrypted(bytes),
    }
}

/// ZIP: general-purpose flag bit 0 (traditional PKWARE or strong encryption) or compression
/// method 99 (WinZip AES), in any local header or central-directory record. Records are found
/// by signature scan, like the entry names, so a record hidden from one extractor still counts.
fn zip_encrypted(bytes: &[u8]) -> bool {
    const CENTRAL: &[u8] = b"PK\x01\x02";
    const LOCAL: &[u8] = b"PK\x03\x04";
    const WINZIP_AES: u16 = 99;
    let mut i = 0usize;
    while i + 4 <= bytes.len() {
        let sig = bytes.get(i..i + 4);
        let (flags_at, method_at) = if sig == Some(CENTRAL) {
            (8, 10)
        } else if sig == Some(LOCAL) {
            (6, 8)
        } else {
            i += 1;
            continue;
        };
        let encrypted = read_u16(bytes, i + flags_at).is_some_and(|f| f & 1 != 0)
            || read_u16(bytes, i + method_at) == Some(WINZIP_AES);
        if encrypted {
            return true;
        }
        i += 4;
    }
    false
}

/// RAR 4: the main header's "block headers encrypted" flag (0x0080), or a file header's
/// "password" flag (0x0004).
fn rar4_encrypted(bytes: &[u8]) -> bool {
    const MAIN_HEADER: u8 = 0x73;
    const FILE_HEADER: u8 = 0x74;
    const END_OF_ARCHIVE: u8 = 0x7B;
    const HAS_ADD_SIZE: u16 = 0x8000;
    const MIN_HEADER: usize = 7;
    let mut pos = RAR4_SIGNATURE.len();
    for _ in 0..MAX_RAR_BLOCKS {
        let (Some(kind), Some(flags), Some(size)) =
            (bytes.get(pos + 2).copied(), read_u16(bytes, pos + 3), read_u16(bytes, pos + 5))
        else {
            return false;
        };
        let size = usize::from(size);
        match kind {
            MAIN_HEADER if flags & 0x0080 != 0 => return true,
            FILE_HEADER if flags & 0x0004 != 0 => return true,
            END_OF_ARCHIVE => return false,
            _ => {}
        }
        if size < MIN_HEADER {
            return false;
        }
        let add = if flags & HAS_ADD_SIZE != 0 { read_u32(bytes, pos + MIN_HEADER).map_or(0, |n| n as usize) } else { 0 };
        let Some(next) = pos.checked_add(size).and_then(|p| p.checked_add(add)) else { return false };
        pos = next;
    }
    false
}

/// RAR 5: an archive encryption header (type 4: every following header is encrypted), or a
/// file / service header with a file-encryption extra record (type 0x01).
fn rar5_encrypted(bytes: &[u8]) -> bool {
    const FILE_HEADER: u64 = 2;
    const SERVICE_HEADER: u64 = 3;
    const ENCRYPTION_HEADER: u64 = 4;
    const END_OF_ARCHIVE: u64 = 5;
    const HAS_EXTRA: u64 = 0x0001;
    const HAS_DATA: u64 = 0x0002;
    const FILE_ENCRYPTION_RECORD: u64 = 0x01;
    let mut pos = RAR5_SIGNATURE.len();
    for _ in 0..MAX_RAR_BLOCKS {
        // CRC32, then the header size (counted from the header type onwards).
        let Some((header_size, at)) = read_vint(bytes, pos + 4) else { return false };
        let Some(header_end) = usize::try_from(header_size).ok().and_then(|s| at.checked_add(s)) else { return false };
        if header_end > bytes.len() {
            return false;
        }
        let Some((kind, at)) = read_vint(bytes, at) else { return false };
        let Some((flags, mut at)) = read_vint(bytes, at) else { return false };
        let mut extra_size = 0u64;
        let mut data_size = 0u64;
        if flags & HAS_EXTRA != 0 {
            let Some((n, next)) = read_vint(bytes, at) else { return false };
            extra_size = n;
            at = next;
        }
        if flags & HAS_DATA != 0 {
            let Some((n, _)) = read_vint(bytes, at) else { return false };
            data_size = n;
        }
        match kind {
            ENCRYPTION_HEADER => return true,
            END_OF_ARCHIVE => return false,
            FILE_HEADER | SERVICE_HEADER if extra_size > 0 => {
                let extra = usize::try_from(extra_size)
                    .ok()
                    .and_then(|n| header_end.checked_sub(n))
                    .and_then(|start| bytes.get(start..header_end));
                if extra.is_some_and(|area| has_rar5_record(area, FILE_ENCRYPTION_RECORD)) {
                    return true;
                }
            }
            _ => {}
        }
        let Some(next) = usize::try_from(data_size).ok().and_then(|d| header_end.checked_add(d)) else { return false };
        pos = next;
    }
    false
}

/// Whether a RAR 5 extra area holds a record of type `wanted`.
fn has_rar5_record(area: &[u8], wanted: u64) -> bool {
    let mut pos = 0usize;
    while pos < area.len() {
        let Some((size, at)) = read_vint(area, pos) else { return false };
        let Some((kind, _)) = read_vint(area, at) else { return false };
        if kind == wanted {
            return true;
        }
        let Some(next) = usize::try_from(size).ok().and_then(|s| at.checked_add(s)) else { return false };
        if next <= pos {
            return false;
        }
        pos = next;
    }
    false
}

/// 7z: the AES-256 + SHA-256 coder (`06 F1 07 01`) named in the archive's next header, which is
/// where the coders of an encrypted header (and of plainly stored headers) are listed.
///
/// Limit: when only the data is encrypted and the header is LZMA-compressed (7-Zip without
/// "encrypt file names"), the coder list sits inside the compressed header and is not seen.
fn seven_zip_encrypted(bytes: &[u8]) -> bool {
    const AES_CODER: &[u8] = &[0x06, 0xF1, 0x07, 0x01];
    const START_HEADER_END: u64 = 32;
    let (Some(offset), Some(size)) = (read_u64(bytes, 12), read_u64(bytes, 20)) else { return false };
    let Some(start) = START_HEADER_END.checked_add(offset).and_then(|s| usize::try_from(s).ok()) else { return false };
    let Some(end) = usize::try_from(size).ok().and_then(|s| start.checked_add(s)) else { return false };
    bytes.get(start..end).is_some_and(|header| header.windows(AES_CODER.len()).any(|w| w == AES_CODER))
}

/// A RAR 5 variable-length integer: 7 bits per byte, low bits first, high bit = more follows.
fn read_vint(bytes: &[u8], at: usize) -> Option<(u64, usize)> {
    const MAX_BYTES: usize = 10;
    let mut value = 0u64;
    for i in 0..MAX_BYTES {
        let b = *bytes.get(at.checked_add(i)?)?;
        value |= u64::from(b & 0x7F).checked_shl(u32::try_from(7 * i).ok()?)?;
        if b & 0x80 == 0 {
            return Some((value, at + i + 1));
        }
    }
    None
}

pub(crate) fn read_u16(bytes: &[u8], at: usize) -> Option<u16> {
    let b: [u8; 2] = bytes.get(at..at.checked_add(2)?)?.try_into().ok()?;
    Some(u16::from_le_bytes(b))
}

fn read_u32(bytes: &[u8], at: usize) -> Option<u32> {
    let b: [u8; 4] = bytes.get(at..at.checked_add(4)?)?.try_into().ok()?;
    Some(u32::from_le_bytes(b))
}

fn read_u64(bytes: &[u8], at: usize) -> Option<u64> {
    let b: [u8; 8] = bytes.get(at..at.checked_add(8)?)?.try_into().ok()?;
    Some(u64::from_le_bytes(b))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use proptest::prelude::*;

    /// A stored ZIP with one entry, with the given general-purpose flags and method.
    pub(crate) fn zip(entry: &str, flags: u16, method: u16) -> Vec<u8> {
        let name = entry.as_bytes();
        let n = u16::try_from(name.len()).unwrap().to_le_bytes();
        let mut z = Vec::new();
        z.extend_from_slice(b"PK\x03\x04\x14\x00");
        z.extend_from_slice(&flags.to_le_bytes());
        z.extend_from_slice(&method.to_le_bytes());
        z.extend_from_slice(&[0; 4]); // time, date
        z.extend_from_slice(&[0; 12]); // crc, sizes
        z.extend_from_slice(&n);
        z.extend_from_slice(&[0, 0]);
        z.extend_from_slice(name);
        let cd = z.len();
        z.extend_from_slice(b"PK\x01\x02\x14\x00\x14\x00");
        z.extend_from_slice(&flags.to_le_bytes());
        z.extend_from_slice(&method.to_le_bytes());
        z.extend_from_slice(&[0; 4]);
        z.extend_from_slice(&[0; 12]);
        z.extend_from_slice(&n);
        z.extend_from_slice(&[0; 12]); // extra, comment, disk, attrs
        z.extend_from_slice(&[0; 4]); // local header offset
        z.extend_from_slice(name);
        let cd_len = u32::try_from(z.len() - cd).unwrap().to_le_bytes();
        z.extend_from_slice(b"PK\x05\x06\x00\x00\x00\x00\x01\x00\x01\x00");
        z.extend_from_slice(&cd_len);
        z.extend_from_slice(&u32::try_from(cd).unwrap().to_le_bytes());
        z.extend_from_slice(&[0, 0]);
        z
    }

    fn rar4_block(kind: u8, flags: u16, body: &[u8]) -> Vec<u8> {
        let size = u16::try_from(7 + body.len()).unwrap();
        let mut b = vec![0, 0, kind];
        b.extend_from_slice(&flags.to_le_bytes());
        b.extend_from_slice(&size.to_le_bytes());
        b.extend_from_slice(body);
        b
    }

    /// RAR 4: main header, one file header (with the given flags), end of archive.
    pub(crate) fn rar4(main_flags: u16, file_flags: u16) -> Vec<u8> {
        let mut r = RAR4_SIGNATURE.to_vec();
        r.extend(rar4_block(0x73, main_flags, &[0; 6]));
        // File header: PACK_SIZE (the ADD_SIZE, here 3 bytes of data) + the rest of the fields.
        let mut body = 3u32.to_le_bytes().to_vec();
        body.extend_from_slice(&[0; 21]);
        body.extend_from_slice(&5u16.to_le_bytes()); // name size
        body.extend_from_slice(&[0; 4]); // attributes
        body.extend_from_slice(b"a.txt");
        r.extend(rar4_block(0x74, file_flags | 0x8000, &body));
        r.extend_from_slice(b"abc");
        r.extend(rar4_block(0x7B, 0, &[]));
        r
    }

    fn vint(mut n: u64) -> Vec<u8> {
        let mut out = Vec::new();
        loop {
            let b = (n & 0x7F) as u8;
            n >>= 7;
            if n == 0 {
                out.push(b);
                return out;
            }
            out.push(b | 0x80);
        }
    }

    fn rar5_block(kind: u64, extra: &[u8], data: &[u8]) -> Vec<u8> {
        let mut fields = vint(kind);
        let mut flags = 0u64;
        if !extra.is_empty() {
            flags |= 1;
        }
        if !data.is_empty() {
            flags |= 2;
        }
        fields.extend(vint(flags));
        if !extra.is_empty() {
            fields.extend(vint(extra.len() as u64));
        }
        if !data.is_empty() {
            fields.extend(vint(data.len() as u64));
        }
        fields.extend_from_slice(&[0, 0, 0]); // type-specific fields
        fields.extend_from_slice(extra);
        let mut b = vec![0; 4]; // CRC32
        b.extend(vint(fields.len() as u64));
        b.extend(fields);
        b.extend_from_slice(data);
        b
    }

    /// RAR 5: main header, one file header (optionally with a file-encryption record), end.
    pub(crate) fn rar5(encrypted_file: bool, encrypted_headers: bool) -> Vec<u8> {
        let mut r = RAR5_SIGNATURE.to_vec();
        if encrypted_headers {
            r.extend(rar5_block(4, &[], &[]));
            r.extend_from_slice(&[0xAB; 32]);
            return r;
        }
        r.extend(rar5_block(1, &[], &[]));
        // An unrelated extra record (type 3, file time) before the encryption record.
        let mut extra = vec![2, 3, 0];
        if encrypted_file {
            extra.extend_from_slice(&[3, 1, 0, 0]);
        }
        r.extend(rar5_block(2, &extra, b"data"));
        r.extend(rar5_block(5, &[], &[]));
        r
    }

    /// 7z with a next header holding `header` (e.g. a coder list).
    pub(crate) fn seven_zip(header: &[u8]) -> Vec<u8> {
        let mut s = SEVEN_ZIP_SIGNATURE.to_vec();
        s.extend_from_slice(&[0, 4]); // version
        s.extend_from_slice(&[0; 4]); // start header CRC
        s.extend_from_slice(&4u64.to_le_bytes()); // next header offset (after 4 packed bytes)
        s.extend_from_slice(&(header.len() as u64).to_le_bytes());
        s.extend_from_slice(&[0; 4]); // next header CRC
        s.extend_from_slice(&[0xEE; 4]); // packed streams
        s.extend_from_slice(header);
        s
    }

    /// The coder list of an encoded (encrypted) 7z header: kEncodedHeader, then AES.
    pub(crate) const SEVEN_ZIP_AES_HEADER: &[u8] = &[0x17, 0x06, 0x00, 0x01, 0x0B, 0x01, 0x00, 0x24, 0x06, 0xF1, 0x07, 0x01];

    #[test]
    fn zip_flag_bit_0_and_winzip_aes_are_encrypted() {
        assert!(is_encrypted(ArchiveFormat::Zip, &zip("a.txt", 0x0001, 0)));
        assert!(is_encrypted(ArchiveFormat::Zip, &zip("a.txt", 0x0000, 99)));
        assert!(!is_encrypted(ArchiveFormat::Zip, &zip("a.txt", 0x0008, 8)));
    }

    #[test]
    fn rar4_password_flags() {
        assert!(is_encrypted(ArchiveFormat::Rar4, &rar4(0, 0x0004)));
        assert!(is_encrypted(ArchiveFormat::Rar4, &rar4(0x0080, 0)));
        assert!(!is_encrypted(ArchiveFormat::Rar4, &rar4(0, 0)));
        assert_eq!(ArchiveFormat::sniff(&rar4(0, 0)), Some(ArchiveFormat::Rar4));
    }

    #[test]
    fn rar5_encryption_header_and_file_encryption_record() {
        assert!(is_encrypted(ArchiveFormat::Rar5, &rar5(true, false)));
        assert!(is_encrypted(ArchiveFormat::Rar5, &rar5(false, true)));
        assert!(!is_encrypted(ArchiveFormat::Rar5, &rar5(false, false)));
        assert_eq!(ArchiveFormat::sniff(&rar5(false, false)), Some(ArchiveFormat::Rar5));
    }

    #[test]
    fn seven_zip_aes_coder_in_next_header() {
        assert!(is_encrypted(ArchiveFormat::SevenZip, &seven_zip(SEVEN_ZIP_AES_HEADER)));
        // LZMA coder (03 01 01) only.
        assert!(!is_encrypted(ArchiveFormat::SevenZip, &seven_zip(&[0x17, 0x06, 0x00, 0x01, 0x0B, 0x01, 0x00, 0x23, 0x03, 0x01, 0x01, 0x05])));
        // The AES id in the packed data, outside the next header, does not count.
        let mut decoy = seven_zip(&[0x01]);
        decoy.splice(32..36, [0x06, 0xF1, 0x07, 0x01]);
        assert!(!is_encrypted(ArchiveFormat::SevenZip, &decoy));
    }

    #[test]
    fn vint_round_trip_and_overlong() {
        for n in [0u64, 1, 127, 128, 300, u64::from(u32::MAX), u64::MAX] {
            assert_eq!(read_vint(&vint(n), 0), Some((n, vint(n).len())));
        }
        assert_eq!(read_vint(&[0xFF; 11], 0), None);
    }

    proptest! {
        #[test]
        fn arbitrary_bytes_after_a_signature_never_panic(
            which in 0usize..4,
            tail in proptest::collection::vec(any::<u8>(), 0..600),
        ) {
            let sig: &[u8] = [&b"PK\x03\x04"[..], RAR4_SIGNATURE, RAR5_SIGNATURE, SEVEN_ZIP_SIGNATURE][which];
            let mut bytes = sig.to_vec();
            bytes.extend(tail);
            if let Some(format) = ArchiveFormat::sniff(&bytes) {
                let _ = is_encrypted(format, &bytes);
            }
        }

        #[test]
        fn truncated_archives_never_panic(cut in 0usize..200, which in 0usize..5) {
            let full = match which {
                0 => zip("a.txt", 1, 0),
                1 => rar4(0, 4),
                2 => rar5(true, false),
                3 => rar5(false, true),
                _ => seven_zip(SEVEN_ZIP_AES_HEADER),
            };
            let bytes = full.get(..cut.min(full.len())).unwrap_or_default();
            if let Some(format) = ArchiveFormat::sniff(bytes) {
                let _ = is_encrypted(format, bytes);
            }
        }
    }
}
