//! S/MIME on the Windows certificate services: `KeyProvider` over CNG (`NCryptSignHash` /
//! `NCryptDecrypt` on the key of a certificate in the user's store, including non-exportable
//! keys and smart cards / USB tokens) and `CertChainVerifier` over CryptoAPI
//! (`CertGetCertificateChain` for the Email Protection EKU, `PFXImportCertStore`).
//!
//! Key handles are the upper-case hex SHA-1 thumbprint of the certificate, the identifier
//! Windows itself shows. The private key never leaves the key storage provider.
#![allow(unsafe_code)]

use std::ffi::c_void;
use std::path::PathBuf;
use std::ptr;

use vietmail_core_types::{CryptoFeature, ErrorCode, InputField, KeyTokenIssue, PlatformService, UtcTimestamp};
use vietmail_ports::{
    CertChainVerifier, CertMetadata, ChainFailure, ChainVerdict, KeyEncryptionAlgorithm, KeyHandle, KeyInfo,
    KeyProvider, RevocationMode, SecretBytes, SecretString, SignatureAlgorithm,
};
use windows_sys::Win32::Foundation::{
    ERROR_CANCELLED, ERROR_INVALID_PASSWORD, FILETIME, GetLastError, NTE_DEVICE_NOT_FOUND, NTE_DEVICE_NOT_READY,
    NTE_SILENT_CONTEXT, NTE_USER_CANCELLED, SCARD_E_CANCELLED, SCARD_E_INVALID_CHV, SCARD_E_NO_READERS_AVAILABLE,
    SCARD_E_NO_SMARTCARD, SCARD_E_READER_UNAVAILABLE, SCARD_W_CANCELLED_BY_USER, SCARD_W_CARD_NOT_AUTHENTICATED,
    SCARD_W_CHV_BLOCKED, SCARD_W_REMOVED_CARD, SCARD_W_WRONG_CHV,
};
use windows_sys::Win32::Security::Cryptography::{
    BCRYPT_OAEP_PADDING_INFO, BCRYPT_PKCS1_PADDING_INFO, BCRYPT_PSS_PADDING_INFO, BCRYPT_SHA1_ALGORITHM,
    BCRYPT_SHA256_ALGORITHM, BCRYPT_SHA384_ALGORITHM, BCRYPT_SHA512_ALGORITHM, CERT_CHAIN_CACHE_ONLY_URL_RETRIEVAL,
    CERT_CHAIN_CONTEXT, CERT_CHAIN_ENGINE_CONFIG, CERT_CHAIN_PARA, CERT_CHAIN_REVOCATION_CHECK_CACHE_ONLY,
    CERT_CHAIN_REVOCATION_CHECK_CHAIN_EXCLUDE_ROOT, CERT_CONTEXT, CERT_FIND_SHA1_HASH, CERT_KEY_PROV_INFO_PROP_ID,
    CERT_SHA1_HASH_PROP_ID, CERT_STORE_ADD_REPLACE_EXISTING, CERT_STORE_PROV_MEMORY, CERT_STORE_PROV_SYSTEM_W,
    CERT_SYSTEM_STORE_CURRENT_USER, CERT_TRUST_IS_EXPLICIT_DISTRUST, CERT_TRUST_IS_NOT_SIGNATURE_VALID, CERT_TRUST_IS_NOT_TIME_VALID,
    CERT_TRUST_IS_NOT_VALID_FOR_USAGE, CERT_TRUST_IS_OFFLINE_REVOCATION, CERT_TRUST_IS_PARTIAL_CHAIN,
    CERT_TRUST_IS_REVOKED, CERT_TRUST_IS_UNTRUSTED_ROOT, CERT_TRUST_REVOCATION_STATUS_UNKNOWN, CERT_USAGE_MATCH,
    CRYPT_ACQUIRE_COMPARE_KEY_FLAG, CRYPT_ACQUIRE_ONLY_NCRYPT_KEY_FLAG, CRYPT_INTEGER_BLOB, CRYPT_USER_KEYSET,
    CTL_USAGE, CertAddCertificateContextToStore, CertAddEncodedCertificateToStore, CertCloseStore,
    CertCreateCertificateChainEngine, CertCreateCertificateContext, CertEnumCertificatesInStore,
    CertFindCertificateInStore, CertFreeCertificateChain, CertFreeCertificateChainEngine, CertFreeCertificateContext,
    CertGetCertificateChain, CertGetCertificateContextProperty, CertOpenStore, CryptAcquireCertificatePrivateKey,
    HCERTCHAINENGINE, HCERTSTORE, NCRYPT_KEY_HANDLE, NCRYPT_PAD_OAEP_FLAG, NCRYPT_PAD_PKCS1_FLAG,
    NCRYPT_PAD_PSS_FLAG, NCryptDecrypt, NCryptFreeObject, NCryptSignHash, PFXImportCertStore, PKCS_7_ASN_ENCODING,
    PKCS12_ALWAYS_CNG_KSP, USAGE_MATCH_TYPE_AND, X509_ASN_ENCODING,
};
use zeroize::{Zeroize, Zeroizing};

/// `szOID_PKIX_KP_EMAIL_PROTECTION`, NUL-terminated.
const EMAIL_PROTECTION: &[u8] = b"1.3.6.1.5.5.7.3.4\0";
const ENCODING: u32 = X509_ASN_ENCODING | PKCS_7_ASN_ENCODING;

fn key_store() -> ErrorCode {
    ErrorCode::PlatformFailure { service: PlatformService::KeyStore }
}

/// `CryptAcquireCertificatePrivateKey` uses GetLastError, while NCrypt operations return the
/// provider status directly. In both cases smart-card errors carry the same HRESULT bits.
fn key_operation_error(status: i32, fallback: ErrorCode) -> ErrorCode {
    const CANCELLED_HRESULT: i32 = (0x8007_0000 | ERROR_CANCELLED) as i32;
    const CANCELLED_WIN32: i32 = ERROR_CANCELLED as i32;
    let issue = match status {
        NTE_DEVICE_NOT_FOUND | NTE_DEVICE_NOT_READY | SCARD_E_NO_READERS_AVAILABLE | SCARD_E_NO_SMARTCARD
        | SCARD_E_READER_UNAVAILABLE | SCARD_W_REMOVED_CARD => KeyTokenIssue::DeviceUnavailable,
        NTE_SILENT_CONTEXT | SCARD_W_CARD_NOT_AUTHENTICATED => KeyTokenIssue::PinRequired,
        SCARD_E_INVALID_CHV | SCARD_W_WRONG_CHV | SCARD_W_CHV_BLOCKED => KeyTokenIssue::PinRejected,
        NTE_USER_CANCELLED | SCARD_E_CANCELLED | SCARD_W_CANCELLED_BY_USER | CANCELLED_WIN32 | CANCELLED_HRESULT => {
            KeyTokenIssue::Cancelled
        }
        _ => return fallback,
    };
    ErrorCode::CryptoToken { issue }
}

fn cert_store() -> ErrorCode {
    ErrorCode::PlatformFailure { service: PlatformService::CertificateStore }
}

/// NUL-terminated UTF-16.
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn len32(len: usize) -> Result<u32, ErrorCode> {
    u32::try_from(len).map_err(|_| ErrorCode::CryptoMalformed)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02X}")).collect()
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| s.get(i..i + 2).and_then(|h| u8::from_str_radix(h, 16).ok())).collect()
}

/// Unix time → `FILETIME` (100 ns ticks since 1601-01-01).
fn filetime(at: UtcTimestamp) -> FILETIME {
    const EPOCH_DIFF_SECS: i64 = 11_644_473_600;
    let ticks = u64::try_from(at.as_unix_seconds().saturating_add(EPOCH_DIFF_SECS)).unwrap_or(0).saturating_mul(10_000_000);
    FILETIME { dwLowDateTime: (ticks & 0xFFFF_FFFF) as u32, dwHighDateTime: (ticks >> 32) as u32 }
}

/// An open certificate store, closed on drop.
struct Store(HCERTSTORE);

impl Drop for Store {
    fn drop(&mut self) {
        // SAFETY: `self.0` is a store handle this wrapper opened and nothing else closes.
        unsafe { CertCloseStore(self.0, 0) };
    }
}

impl Store {
    fn memory() -> Result<Self, ErrorCode> {
        // SAFETY: the memory provider takes no parameter.
        let h = unsafe { CertOpenStore(CERT_STORE_PROV_MEMORY, 0, 0, 0, ptr::null()) };
        if h.is_null() { Err(cert_store()) } else { Ok(Self(h)) }
    }

    /// The current user's system store `name` (created when missing).
    fn system(name: &[u16]) -> Result<Self, ErrorCode> {
        // SAFETY: `name` is a NUL-terminated UTF-16 buffer that outlives the call.
        let h = unsafe { CertOpenStore(CERT_STORE_PROV_SYSTEM_W, 0, 0, CERT_SYSTEM_STORE_CURRENT_USER, name.as_ptr().cast()) };
        if h.is_null() { Err(cert_store()) } else { Ok(Self(h)) }
    }

    /// Adds DER certificates (unreadable ones are skipped: they just cannot join the chain).
    fn with_certificates(certs: &[Vec<u8>]) -> Result<Self, ErrorCode> {
        let store = Self::memory()?;
        for der in certs {
            let Ok(len) = len32(der.len()) else { continue };
            // SAFETY: `der` is a live buffer of `len` bytes; no context is returned.
            unsafe {
                CertAddEncodedCertificateToStore(store.0, ENCODING, der.as_ptr(), len, CERT_STORE_ADD_REPLACE_EXISTING, ptr::null_mut())
            };
        }
        Ok(store)
    }

    fn find(&self, handle: &KeyHandle) -> Result<Cert, ErrorCode> {
        let mut thumb = unhex(&handle.0).ok_or(ErrorCode::CryptoIdentityMissing)?;
        let blob = CRYPT_INTEGER_BLOB { cbData: len32(thumb.len())?, pbData: thumb.as_mut_ptr() };
        // SAFETY: `blob` points into `thumb`, alive for the call; a found context is owned by `Cert`.
        let c = unsafe {
            CertFindCertificateInStore(self.0, ENCODING, 0, CERT_FIND_SHA1_HASH, ptr::from_ref(&blob).cast(), ptr::null())
        };
        Cert::owned(c).ok_or(ErrorCode::CryptoIdentityMissing)
    }

    /// Every certificate in the store.
    fn certificates(&self) -> Vec<Cert> {
        let mut out = Vec::new();
        let mut prev: *const CERT_CONTEXT = ptr::null();
        loop {
            // SAFETY: `prev` is null or the context the previous call returned, which this call
            // frees; the returned context is duplicated before the next iteration frees it.
            let next = unsafe { CertEnumCertificatesInStore(self.0, prev) };
            if next.is_null() {
                return out;
            }
            // SAFETY: `next` is a live context; the duplicate is owned by `Cert`.
            if let Some(c) = Cert::owned(unsafe { windows_sys::Win32::Security::Cryptography::CertDuplicateCertificateContext(next) }) {
                out.push(c);
            }
            prev = next;
        }
    }
}

/// A certificate context, freed on drop.
struct Cert(*const CERT_CONTEXT);

impl Drop for Cert {
    fn drop(&mut self) {
        // SAFETY: `self.0` is a context this wrapper owns one reference to.
        unsafe { CertFreeCertificateContext(self.0) };
    }
}

impl Cert {
    fn owned(c: *const CERT_CONTEXT) -> Option<Self> {
        if c.is_null() { None } else { Some(Self(c)) }
    }

    fn from_der(der: &[u8]) -> Option<Self> {
        let len = len32(der.len()).ok()?;
        // SAFETY: `der` is a live buffer of `len` bytes; CryptoAPI copies it.
        Self::owned(unsafe { CertCreateCertificateContext(ENCODING, der.as_ptr(), len) })
    }

    fn der(&self) -> &[u8] {
        // SAFETY: a live context's `pbCertEncoded` holds `cbCertEncoded` bytes for its lifetime.
        unsafe {
            let c = &*self.0;
            std::slice::from_raw_parts(c.pbCertEncoded, c.cbCertEncoded as usize)
        }
    }

    fn property(&self, id: u32) -> Option<Vec<u8>> {
        let mut size = 0u32;
        // SAFETY: a size query (null buffer) on a live context.
        if unsafe { CertGetCertificateContextProperty(self.0, id, ptr::null_mut(), &mut size) } == 0 {
            return None;
        }
        let mut buf = vec![0u8; size as usize];
        // SAFETY: `buf` has room for `size` bytes.
        let ok = unsafe { CertGetCertificateContextProperty(self.0, id, buf.as_mut_ptr().cast(), &mut size) };
        buf.truncate(size as usize);
        (ok != 0).then_some(buf)
    }

    fn has_private_key(&self) -> bool {
        self.property(CERT_KEY_PROV_INFO_PROP_ID).is_some()
    }

    fn thumbprint(&self) -> Result<KeyHandle, ErrorCode> {
        self.property(CERT_SHA1_HASH_PROP_ID).map(|h| KeyHandle(hex(&h))).ok_or_else(cert_store)
    }

    /// The CNG key of this certificate (the OS may prompt for a PIN / token here).
    fn private_key(&self) -> Result<NcryptKey, ErrorCode> {
        let mut handle = 0usize;
        let mut spec = 0u32;
        let mut free = 0i32;
        // SAFETY: out-pointers to locals; the key handle is released by `NcryptKey` if the caller
        // must free it.
        let ok = unsafe {
            CryptAcquireCertificatePrivateKey(
                self.0,
                CRYPT_ACQUIRE_ONLY_NCRYPT_KEY_FLAG | CRYPT_ACQUIRE_COMPARE_KEY_FLAG,
                ptr::null(),
                &mut handle,
                &mut spec,
                &mut free,
            )
        };
        if ok == 0 {
            // SAFETY: reads the calling thread's last error immediately after the failed call.
            let error = unsafe { GetLastError() } as i32;
            return Err(key_operation_error(error, ErrorCode::CryptoIdentityMissing));
        }
        Ok(NcryptKey { handle, owned: free != 0 })
    }
}

/// A CNG key handle, freed on drop when the caller owns it.
struct NcryptKey {
    handle: NCRYPT_KEY_HANDLE,
    owned: bool,
}

impl Drop for NcryptKey {
    fn drop(&mut self) {
        if self.owned {
            // SAFETY: an owned handle returned by `CryptAcquireCertificatePrivateKey`.
            unsafe { NCryptFreeObject(self.handle) };
        }
    }
}

/// A chain engine: the user's default (null) or one anchored only on given roots.
struct Engine(HCERTCHAINENGINE);

impl Drop for Engine {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: an engine this wrapper created.
            unsafe { CertFreeCertificateChainEngine(self.0) };
        }
    }
}

/// The OS verdict from a chain's error bits and its length.
fn verdict(error: u32, elements: u32) -> ChainVerdict {
    let failure = if error & CERT_TRUST_IS_REVOKED != 0 {
        Some(ChainFailure::Revoked)
    } else if error & (CERT_TRUST_IS_NOT_SIGNATURE_VALID | CERT_TRUST_IS_EXPLICIT_DISTRUST) != 0 {
        Some(ChainFailure::Malformed)
    } else if error & CERT_TRUST_IS_NOT_TIME_VALID != 0 {
        Some(ChainFailure::Expired)
    } else if error & CERT_TRUST_IS_NOT_VALID_FOR_USAGE != 0 {
        Some(ChainFailure::MissingEmailProtectionEku)
    } else if error & (CERT_TRUST_IS_UNTRUSTED_ROOT | CERT_TRUST_IS_PARTIAL_CHAIN) != 0 {
        Some(ChainFailure::UntrustedRoot)
    } else if error & !(CERT_TRUST_REVOCATION_STATUS_UNKNOWN | CERT_TRUST_IS_OFFLINE_REVOCATION) != 0 {
        Some(ChainFailure::Malformed)
    } else {
        None
    };
    // Revocation was really consulted only when no element's status is unknown or offline, and
    // there was an issued certificate to check (the root itself is excluded).
    let revocation_unknown = error & (CERT_TRUST_REVOCATION_STATUS_UNKNOWN | CERT_TRUST_IS_OFFLINE_REVOCATION) != 0;
    let revoked = failure == Some(ChainFailure::Revoked);
    ChainVerdict { trusted: failure.is_none(), revocation_checked: revoked || (!revocation_unknown && elements >= 2), failure }
}

/// Fills `buf` with `password` as NUL-terminated UTF-16, runs `f` on it, then wipes `buf` in
/// place, whatever `f` returned. The length is kept so the wipe can be checked.
fn with_wide_password<T>(password: &str, buf: &mut Vec<u16>, f: impl FnOnce(*const u16) -> T) -> T {
    buf.zeroize();
    // UTF-16 never needs more code units than UTF-8 has bytes: reserving first means the buffer
    // is never reallocated, so no unwiped copy is left behind.
    buf.reserve(password.len() + 1);
    buf.extend(password.encode_utf16());
    buf.push(0);
    let out = f(buf.as_ptr());
    buf.as_mut_slice().zeroize();
    out
}

/// The Windows certificate services for S/MIME.
#[derive(Debug, Clone)]
pub struct WindowsCertStore {
    /// The user's system store holding the identities (`MY`, the "Personal" store).
    store: String,
    roots: TrustRoots,
}

#[derive(Debug, Clone)]
enum TrustRoots {
    System { extra_dir: Option<PathBuf> },
    Isolated(Vec<Vec<u8>>),
}

impl Default for WindowsCertStore {
    fn default() -> Self {
        Self { store: "MY".to_owned(), roots: TrustRoots::System { extra_dir: None } }
    }
}

impl WindowsCertStore {
    /// Trust roots for S/MIME only. The system trust stores are checked first. On an unanchored
    /// chain, `.pem`, `.cer`, `.crt` and `.der` files in `dir` add local root CA trust without
    /// modifying the Windows stores. Each file contains one certificate.
    #[must_use]
    pub fn with_trust_anchors_dir(dir: PathBuf) -> Self {
        Self { roots: TrustRoots::System { extra_dir: Some(dir) }, ..Self::default() }
    }

    /// Identities in another user store, chains anchored only on `roots` (DER). For tests: no
    /// change to the user's trust settings is needed.
    #[must_use]
    pub fn isolated(store: &str, roots: Vec<Vec<u8>>) -> Self {
        Self { store: store.to_owned(), roots: TrustRoots::Isolated(roots) }
    }

    fn open(&self) -> Result<Store, ErrorCode> {
        Store::system(&wide(&self.store))
    }

    fn exclusive_engine(root_store: &Store) -> Result<Engine, ErrorCode> {
        // SAFETY: all-zero is a valid `CERT_CHAIN_ENGINE_CONFIG` (null handles, no flags).
        let mut config: CERT_CHAIN_ENGINE_CONFIG = unsafe { std::mem::zeroed() };
        config.cbSize = len32(size_of::<CERT_CHAIN_ENGINE_CONFIG>())?;
        config.hExclusiveRoot = root_store.0;
        let mut engine: HCERTCHAINENGINE = ptr::null_mut();
        // SAFETY: `config` and the root store outlive the call; the engine is owned by `Engine`.
        if unsafe { CertCreateCertificateChainEngine(&config, &mut engine) } == 0 {
            return Err(cert_store());
        }
        Ok(Engine(engine))
    }

    /// Imports the `.p12` with `buf` as the password buffer (wiped before returning).
    fn import_with_buffer(&self, pfx: &[u8], password: &str, buf: &mut Vec<u16>) -> Result<CertMetadata, ErrorCode> {
        let mut data = pfx.to_vec();
        let blob = CRYPT_INTEGER_BLOB { cbData: len32(data.len())?, pbData: data.as_mut_ptr() };
        // Non-exportable (no CRYPT_EXPORTABLE), persisted in the user's CNG key storage.
        let flags = CRYPT_USER_KEYSET | PKCS12_ALWAYS_CNG_KSP;
        let (temp, error) = with_wide_password(password, buf, |pw| {
            // SAFETY: `blob` points into `data`, `pw` into the NUL-terminated buffer; both outlive
            // the call. The returned store is owned below.
            let h = unsafe { PFXImportCertStore(&blob, pw, flags) };
            // SAFETY: reads the calling thread's last-error value.
            (h, unsafe { GetLastError() })
        });
        if temp.is_null() {
            return Err(if error == ERROR_INVALID_PASSWORD {
                ErrorCode::InvalidInput { field: InputField::Password }
            } else {
                ErrorCode::CryptoMalformed
            });
        }
        let temp = Store(temp);
        let target = self.open()?;
        let mut first = None;
        for cert in temp.certificates().into_iter().filter(Cert::has_private_key) {
            // SAFETY: both handles are live; no context is returned.
            if unsafe { CertAddCertificateContextToStore(target.0, cert.0, CERT_STORE_ADD_REPLACE_EXISTING, ptr::null_mut()) } == 0 {
                return Err(cert_store());
            }
            if first.is_none() {
                first = Some(vietmail_smime::certificate_info(cert.der())?.metadata);
            }
        }
        first.ok_or(ErrorCode::CryptoIdentityMissing)
    }
}

impl KeyProvider for WindowsCertStore {
    /// Certificates in the store that have a private key.
    fn list_keys(&self) -> Result<Vec<KeyInfo>, ErrorCode> {
        self.open()?
            .certificates()
            .into_iter()
            .filter(Cert::has_private_key)
            .map(|c| Ok(KeyInfo { handle: c.thumbprint()?, public: c.der().to_vec() }))
            .collect()
    }

    fn sign_digest(&self, key: &KeyHandle, algorithm: SignatureAlgorithm, digest: &[u8]) -> Result<Vec<u8>, ErrorCode> {
        let hash = match algorithm {
            SignatureAlgorithm::RsaPkcs1Sha256 | SignatureAlgorithm::RsaPssSha256 => BCRYPT_SHA256_ALGORITHM,
            SignatureAlgorithm::RsaPkcs1Sha384 => BCRYPT_SHA384_ALGORITHM,
            SignatureAlgorithm::RsaPkcs1Sha512 => BCRYPT_SHA512_ALGORITHM,
            SignatureAlgorithm::EcdsaP256Sha256 | SignatureAlgorithm::EcdsaP384Sha384 => ptr::null(),
            SignatureAlgorithm::Ed25519 => return Err(ErrorCode::CryptoUnsupported { feature: CryptoFeature::KeyType }),
        };
        let pkcs1 = BCRYPT_PKCS1_PADDING_INFO { pszAlgId: hash };
        let pss = BCRYPT_PSS_PADDING_INFO { pszAlgId: hash, cbSalt: 32 };
        let (padding, flags): (*const c_void, u32) = match algorithm {
            SignatureAlgorithm::RsaPssSha256 => (ptr::from_ref(&pss).cast(), NCRYPT_PAD_PSS_FLAG),
            // ECDSA: no padding; CNG returns r ‖ s (IEEE P1363), as the port specifies.
            _ if hash.is_null() => (ptr::null(), 0),
            _ => (ptr::from_ref(&pkcs1).cast(), NCRYPT_PAD_PKCS1_FLAG),
        };
        let cert = self.open()?.find(key)?;
        let k = cert.private_key()?;
        let digest_len = len32(digest.len())?;
        let mut size = 0u32;
        // SAFETY: size query; `padding` points to a local alive for the call.
        let hr = unsafe { NCryptSignHash(k.handle, padding, digest.as_ptr(), digest_len, ptr::null_mut(), 0, &mut size, flags) };
        if hr != 0 {
            return Err(key_operation_error(hr, key_store()));
        }
        let mut sig = vec![0u8; size as usize];
        // SAFETY: `sig` has room for `size` bytes.
        let hr = unsafe { NCryptSignHash(k.handle, padding, digest.as_ptr(), digest_len, sig.as_mut_ptr(), size, &mut size, flags) };
        if hr != 0 {
            return Err(key_operation_error(hr, key_store()));
        }
        sig.truncate(size as usize);
        Ok(sig)
    }

    fn decrypt_key(&self, key: &KeyHandle, algorithm: KeyEncryptionAlgorithm, wrapped: &[u8]) -> Result<SecretBytes, ErrorCode> {
        let oaep_hash = match algorithm {
            KeyEncryptionAlgorithm::RsaPkcs1v15 => ptr::null(),
            KeyEncryptionAlgorithm::RsaOaepSha1 => BCRYPT_SHA1_ALGORITHM,
            KeyEncryptionAlgorithm::RsaOaepSha256 => BCRYPT_SHA256_ALGORITHM,
            KeyEncryptionAlgorithm::EcdhP256 | KeyEncryptionAlgorithm::EcdhP384 | KeyEncryptionAlgorithm::X25519 => {
                return Err(ErrorCode::CryptoUnsupported { feature: CryptoFeature::KeyType });
            }
        };
        let oaep = BCRYPT_OAEP_PADDING_INFO { pszAlgId: oaep_hash, pbLabel: ptr::null_mut(), cbLabel: 0 };
        let (padding, flags): (*const c_void, u32) =
            if oaep_hash.is_null() { (ptr::null(), NCRYPT_PAD_PKCS1_FLAG) } else { (ptr::from_ref(&oaep).cast(), NCRYPT_PAD_OAEP_FLAG) };
        let cert = self.open()?.find(key)?;
        let k = cert.private_key()?;
        let input_len = len32(wrapped.len())?;
        let mut size = 0u32;
        // SAFETY: size query; `padding` points to a local alive for the call.
        let hr = unsafe { NCryptDecrypt(k.handle, wrapped.as_ptr(), input_len, padding, ptr::null_mut(), 0, &mut size, flags) };
        if hr != 0 {
            return Err(key_operation_error(hr, ErrorCode::CryptoDecryptionFailed));
        }
        let mut out = Zeroizing::new(vec![0u8; size as usize]);
        // SAFETY: `out` has room for `size` bytes.
        let hr = unsafe { NCryptDecrypt(k.handle, wrapped.as_ptr(), input_len, padding, out.as_mut_ptr(), size, &mut size, flags) };
        if hr != 0 {
            return Err(key_operation_error(hr, ErrorCode::CryptoDecryptionFailed));
        }
        out.truncate(size as usize);
        Ok(out)
    }
}

impl Engine {
    fn verify(&self, leaf: &Cert, extra: &Store, at: UtcTimestamp, revocation: RevocationMode, email_protection: bool) -> Result<ChainVerdict, ErrorCode> {
        let time = filetime(at);
        let mut usage = EMAIL_PROTECTION.as_ptr().cast_mut();
        // SAFETY: all-zero is a valid `CERT_CHAIN_PARA` (no usage, no policy, defaults).
        let mut para: CERT_CHAIN_PARA = unsafe { std::mem::zeroed() };
        para.cbSize = len32(size_of::<CERT_CHAIN_PARA>())?;
        if email_protection {
            para.RequestedUsage =
                CERT_USAGE_MATCH { dwType: USAGE_MATCH_TYPE_AND, Usage: CTL_USAGE { cUsageIdentifier: 1, rgpszUsageIdentifier: &mut usage } };
        }
        let mut flags = CERT_CHAIN_REVOCATION_CHECK_CHAIN_EXCLUDE_ROOT;
        if revocation == RevocationMode::Offline {
            // No network: only what is already cached (CRLs, AIA fetches) is used.
            flags |= CERT_CHAIN_REVOCATION_CHECK_CACHE_ONLY | CERT_CHAIN_CACHE_ONLY_URL_RETRIEVAL;
        }
        let mut chain: *mut CERT_CHAIN_CONTEXT = ptr::null_mut();
        // SAFETY: every pointer refers to a local or a live handle that outlives the call; the
        // chain context is freed below.
        let ok = unsafe {
            CertGetCertificateChain(self.0, leaf.0, &time, extra.0, &para, flags, ptr::null(), &mut chain)
        };
        if ok == 0 || chain.is_null() {
            return Err(cert_store());
        }
        // SAFETY: `chain` is a live chain context; its first simple chain (when any) is live too.
        let (error, elements) = unsafe {
            let c = &*chain;
            let first = if c.cChain > 0 && !c.rgpChain.is_null() { *c.rgpChain } else { ptr::null_mut() };
            (c.TrustStatus.dwErrorStatus, if first.is_null() { 0 } else { (*first).cElement })
        };
        // SAFETY: frees the context obtained above, not used afterwards.
        unsafe { CertFreeCertificateChain(chain) };
        Ok(verdict(error, elements))
    }
}

fn load_roots(dir: &std::path::Path) -> Result<Vec<Vec<u8>>, ErrorCode> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.into()),
    };
    let mut roots = Vec::new();
    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        let supported = path.extension().and_then(std::ffi::OsStr::to_str).is_some_and(|ext| {
            ["pem", "cer", "crt", "der"].iter().any(|candidate| ext.eq_ignore_ascii_case(candidate))
        });
        if supported && entry.file_type()?.is_file() {
            let bytes = std::fs::read(path)?;
            roots.push(vietmail_smime::root_anchor_der(&bytes)?);
        }
    }
    Ok(roots)
}

fn verify_anchored(roots: &[Vec<u8>], leaf: &Cert, extra: &Store, at: UtcTimestamp, revocation: RevocationMode, email_protection: bool) -> Result<ChainVerdict, ErrorCode> {
    let roots = Store::with_certificates(roots)?;
    // Keep the exclusive root store alive until CryptoAPI has finished with the engine.
    WindowsCertStore::exclusive_engine(&roots)?.verify(leaf, extra, at, revocation, email_protection)
}

impl WindowsCertStore {
    fn verify_chain(
        &self,
        leaf: &Cert,
        intermediates_der: &[Vec<u8>],
        at: UtcTimestamp,
        revocation: RevocationMode,
        email_protection: bool,
    ) -> Result<ChainVerdict, ErrorCode> {
        let extra = Store::with_certificates(intermediates_der)?;
        let extra_dir = match &self.roots {
            TrustRoots::Isolated(roots) => return verify_anchored(roots, leaf, &extra, at, revocation, email_protection),
            TrustRoots::System { extra_dir } => extra_dir,
        };
        let system = Engine(ptr::null_mut()).verify(leaf, &extra, at, revocation, email_protection)?;
        if let Some(dir) = extra_dir
            && system.failure == Some(ChainFailure::UntrustedRoot)
        {
            let roots = load_roots(dir)?;
            if !roots.is_empty() {
                return verify_anchored(&roots, leaf, &extra, at, revocation, email_protection);
            }
        }
        Ok(system)
    }

}

impl CertChainVerifier for WindowsCertStore {
    fn verify_email_protection(
        &self,
        leaf_der: &[u8],
        intermediates_der: &[Vec<u8>],
        at: UtcTimestamp,
        revocation: RevocationMode,
    ) -> Result<ChainVerdict, ErrorCode> {
        let untrusted = |failure| ChainVerdict { trusted: false, revocation_checked: false, failure: Some(failure) };
        let Some(leaf) = Cert::from_der(leaf_der) else { return Ok(untrusted(ChainFailure::Malformed)) };
        match vietmail_smime::certificate_has_email_protection(leaf_der) {
            Ok(true) => (),
            Ok(false) => return Ok(untrusted(ChainFailure::MissingEmailProtectionEku)),
            Err(_) => return Ok(untrusted(ChainFailure::Malformed)),
        }
        self.verify_chain(&leaf, intermediates_der, at, revocation, true)
    }

    fn verify_document_signing(
        &self,
        leaf_der: &[u8],
        intermediates_der: &[Vec<u8>],
        at: UtcTimestamp,
        revocation: RevocationMode,
    ) -> Result<Option<ChainVerdict>, ErrorCode> {
        let Some(leaf) = Cert::from_der(leaf_der) else {
            return Ok(Some(ChainVerdict { trusted: false, revocation_checked: false, failure: Some(ChainFailure::Malformed) }));
        };
        self.verify_chain(&leaf, intermediates_der, at, revocation, false).map(Some)
    }

    /// Imports into the user's store with a non-exportable key; the UTF-16 copy of the password
    /// is wiped as soon as Windows returns.
    fn import_pkcs12(&self, pfx: &[u8], password: &SecretString) -> Result<CertMetadata, ErrorCode> {
        let mut buf = Zeroizing::new(Vec::new());
        self.import_with_buffer(pfx, password, &mut buf)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]
mod tests {
    use vietmail_smime::{
        ContentCipher, Signer, VerifyContext, decrypt, encrypt, sign_detached, verify_detached,
    };
    use vietmail_core_types::{EmailAddress, SignatureCoverage, SignatureStatus};

    use super::*;

    /// 2026-12-08, inside the fixtures' validity (the `old` certificate expired in 2021).
    const NOW: UtcTimestamp = UtcTimestamp::from_unix_seconds(1_796_688_000);
    const PASSWORD: &str = "mật-khẩu-thử";

    fn fx(name: &str) -> Vec<u8> {
        std::fs::read(format!("{}/../../testdata/crypto/smime/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
    }

    /// The user's CNG key storage is shared by every store: tests importing the same key would
    /// delete each other's copy on cleanup, so they take turns.
    static KEY_STORAGE: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// A user store unique to the test, removed (with the imported keys) on drop.
    struct TestStore(WindowsCertStore, #[allow(dead_code)] std::sync::MutexGuard<'static, ()>);

    impl TestStore {
        fn new() -> Self {
            let guard = KEY_STORAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let name = format!("VietMail-test-{}", vietmail_core_types::AccountId::new());
            Self(WindowsCertStore::isolated(&name, vec![fx("ca.der")]), guard)
        }
    }

    impl Drop for TestStore {
        fn drop(&mut self) {
            let Ok(store) = self.0.open() else { return };
            for cert in store.certificates() {
                if let Ok(k) = cert.private_key() {
                    // SAFETY: deleting the test key frees its handle, so it must not be freed again.
                    unsafe { windows_sys::Win32::Security::Cryptography::NCryptDeleteKey(k.handle, 0) };
                    std::mem::forget(k);
                }
                // SAFETY: deleting a certificate consumes one reference to its context.
                unsafe {
                    windows_sys::Win32::Security::Cryptography::CertDeleteCertificateFromStore(
                        windows_sys::Win32::Security::Cryptography::CertDuplicateCertificateContext(cert.0),
                    )
                };
            }
            drop(store);
            let name = wide(&self.0.store);
            // SAFETY: unregisters the test store by its NUL-terminated name.
            unsafe {
                windows_sys::Win32::Security::Cryptography::CertUnregisterSystemStore(
                    name.as_ptr().cast(),
                    CERT_SYSTEM_STORE_CURRENT_USER | windows_sys::Win32::Security::Cryptography::CERT_STORE_DELETE_FLAG,
                )
            };
        }
    }

    // ---- email-encryption › Nhập tệp chứng thư PKCS#12 và xóa mật khẩu khỏi RAM

    #[test]
    fn pkcs12_import_keeps_only_public_metadata_and_wipes_the_password_either_way() {
        let t = TestStore::new();
        let mut buf = Vec::new();
        let meta = t.0.import_with_buffer(&fx("alice.p12"), PASSWORD, &mut buf).unwrap();
        assert!(!buf.is_empty() && buf.iter().all(|&c| c == 0), "password buffer wiped after success");
        let expected = vietmail_smime::certificate_info(&fx("alice.der")).unwrap().metadata;
        assert_eq!(meta, expected);

        let mut buf = Vec::new();
        let err = t.0.import_with_buffer(&fx("alice.p12"), "sai mật khẩu", &mut buf).unwrap_err();
        assert_eq!(err, ErrorCode::InvalidInput { field: InputField::Password });
        assert!(!buf.is_empty() && buf.iter().all(|&c| c == 0), "password buffer wiped after failure");

        // The key went to the OS store and is listed by handle; the store holds no exportable copy.
        let keys = t.0.list_keys().unwrap();
        assert_eq!(keys.len(), 1);
        assert_eq!(keys[0].public, fx("alice.der"));
    }

    #[test]
    fn wide_password_buffer_is_wiped_in_place_without_reallocation() {
        let mut buf = Vec::new();
        let seen = with_wide_password(PASSWORD, &mut buf, |p| {
            // SAFETY: `p` points to the NUL-terminated buffer filled just before.
            (0..).map(|i| unsafe { *p.add(i) }).take_while(|&c| c != 0).collect::<Vec<u16>>()
        });
        assert_eq!(String::from_utf16(&seen).unwrap(), PASSWORD);
        assert_eq!(buf.len(), PASSWORD.encode_utf16().count() + 1);
        assert!(buf.iter().all(|&c| c == 0));
    }

    // ---- email-encryption › Ký, mã hóa khi gửi và giải mã khi nhận thư S/MIME qua kho khóa hệ điều hành

    #[test]
    fn signing_and_decryption_are_delegated_to_cng_for_rsa_and_ecdsa_keys() {
        let t = TestStore::new();
        let entity = fx("entity.txt");
        for (p12, der, from) in [("alice.p12", "alice.der", "alice@example.com"), ("carol.p12", "carol.der", "carol@example.com")] {
            t.0.import_pkcs12(&fx(p12), &SecretString::new(PASSWORD.to_owned())).unwrap();
            let handle = t.0.list_keys().unwrap().into_iter().find(|k| k.public == fx(der)).unwrap().handle;
            let cert = fx(der);
            let signer = Signer { provider: &t.0, key: &handle, certificate: &cert, chain: &[] };
            let sig = sign_detached(&entity, &signer, NOW).unwrap();
            let from = [EmailAddress { name: None, addr: from.to_owned() }];
            let ctx = VerifyContext {
                from: &from,
                now: NOW,
                revocation: RevocationMode::Offline,
                chain: &t.0,
                coverage: SignatureCoverage::Whole,
            };
            let v = verify_detached(&entity, &sig, &ctx).unwrap();
            assert_eq!(v.report.status, SignatureStatus::Verified, "{p12}");
            assert!(!v.report.revocation_checked, "test CA publishes no CRL: never claimed checked");
        }
        for cipher in [ContentCipher::Aes256Cbc, ContentCipher::Aes256Gcm] {
            let der = encrypt(&entity, &[fx("alice.der").as_slice()], cipher).unwrap();
            assert_eq!(decrypt(&der, &t.0, &t.0.list_keys().unwrap()).unwrap().as_slice(), entity.as_slice());
        }
    }

    // ---- email-encryption › Xác minh chữ ký S/MIME hợp lệ và từ chối chứng thư hết hạn hoặc lệch From

    #[test]
    fn os_chain_building_checks_anchor_validity_and_email_protection_eku() {
        let t = TestStore::new();
        let at = |der: &str, when| t.0.verify_email_protection(&fx(der), &[], when, RevocationMode::Offline).unwrap();
        let ok = at("alice.der", NOW);
        assert!(ok.trusted && ok.failure.is_none() && !ok.revocation_checked, "{ok:?}");
        assert_eq!(at("old.der", NOW).failure, Some(ChainFailure::Expired));
        assert_eq!(at("noeku.der", NOW).failure, Some(ChainFailure::MissingEmailProtectionEku));
        assert_eq!(at("alice.der", UtcTimestamp::from_unix_seconds(946_684_800)).failure, Some(ChainFailure::Expired));
        let system = WindowsCertStore::default();
        let v = system.verify_email_protection(&fx("alice.der"), &[], NOW, RevocationMode::Offline).unwrap();
        assert_eq!(v.failure, Some(ChainFailure::UntrustedRoot), "the test CA is not trusted by this machine");
        assert_eq!(
            t.0.verify_email_protection(b"not a certificate", &[], NOW, RevocationMode::Offline).unwrap().failure,
            Some(ChainFailure::Malformed)
        );
    }

    #[test]
    fn revocation_is_reported_checked_only_when_it_really_was() {
        assert_eq!(verdict(0, 2), ChainVerdict { trusted: true, revocation_checked: true, failure: None });
        assert!(!verdict(CERT_TRUST_REVOCATION_STATUS_UNKNOWN, 2).revocation_checked);
        assert!(!verdict(CERT_TRUST_IS_OFFLINE_REVOCATION | CERT_TRUST_REVOCATION_STATUS_UNKNOWN, 3).revocation_checked);
        assert!(!verdict(0, 1).revocation_checked, "a lone root is never revocation-checked");
        let revoked = verdict(CERT_TRUST_IS_REVOKED | CERT_TRUST_IS_NOT_TIME_VALID, 2);
        assert_eq!((revoked.trusted, revoked.revocation_checked, revoked.failure), (false, true, Some(ChainFailure::Revoked)));
        assert_eq!(verdict(CERT_TRUST_IS_PARTIAL_CHAIN, 1).failure, Some(ChainFailure::UntrustedRoot));
        assert_eq!(verdict(CERT_TRUST_IS_UNTRUSTED_ROOT | CERT_TRUST_IS_EXPLICIT_DISTRUST, 2).failure, Some(ChainFailure::Malformed));
    }

    #[test]
    fn smart_card_errors_keep_the_user_action_across_sign_and_decrypt() {
        for (status, issue) in [
            (NTE_DEVICE_NOT_READY, KeyTokenIssue::DeviceUnavailable),
            (SCARD_W_REMOVED_CARD, KeyTokenIssue::DeviceUnavailable),
            (NTE_SILENT_CONTEXT, KeyTokenIssue::PinRequired),
            (SCARD_W_WRONG_CHV, KeyTokenIssue::PinRejected),
            (NTE_USER_CANCELLED, KeyTokenIssue::Cancelled),
            (SCARD_W_CANCELLED_BY_USER, KeyTokenIssue::Cancelled),
            (ERROR_CANCELLED as i32, KeyTokenIssue::Cancelled),
        ] {
            let error = ErrorCode::CryptoToken { issue };
            assert_eq!(key_operation_error(status, key_store()), error);
            assert_eq!(key_operation_error(status, ErrorCode::CryptoDecryptionFailed), error);
        }
        assert_eq!(key_operation_error(1, ErrorCode::CryptoDecryptionFailed), ErrorCode::CryptoDecryptionFailed);
    }

    #[test]
    fn unknown_handles_and_unsupported_schemes_are_explicit_errors() {
        let t = TestStore::new();
        assert_eq!(
            t.0.sign_digest(&KeyHandle("00".repeat(20)), SignatureAlgorithm::RsaPkcs1Sha256, &[0; 32]),
            Err(ErrorCode::CryptoIdentityMissing)
        );
        assert_eq!(
            t.0.decrypt_key(&KeyHandle("zz".into()), KeyEncryptionAlgorithm::X25519, &[]),
            Err(ErrorCode::CryptoUnsupported { feature: CryptoFeature::KeyType })
        );
    }

    /// Cài đặt › Bảo mật lists the user's real "Personal" store (USB-token certificates are
    /// propagated there). Machine-dependent: `cargo test -p vietmail-platform-win -- --ignored`.
    #[test]
    #[ignore = "reads the real Windows certificate store of this machine"]
    fn the_personal_store_of_this_machine_is_listed() {
        let keys = WindowsCertStore::default().list_keys().unwrap();
        for k in &keys {
            let info = vietmail_smime::certificate_info(&k.public).map(|i| i.metadata.subject);
            println!("{} {:?}", k.handle.0, info);
        }
        println!("{} certificate(s) with a private key", keys.len());
    }
}
