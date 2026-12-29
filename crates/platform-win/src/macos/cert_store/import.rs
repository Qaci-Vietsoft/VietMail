//! PKCS#12 files into a keychain.
#![allow(unsafe_code)]

use std::ffi::{c_char, c_void};
use std::ptr;

use core_foundation::array::{CFArray, CFArrayRef};
use core_foundation::base::{CFType, TCFType, kCFAllocatorDefault, kCFAllocatorNull};
use core_foundation::boolean::CFBoolean;
use core_foundation::data::CFData;
use core_foundation::dictionary::CFDictionary;
use core_foundation::string::{CFString, CFStringCreateWithCharactersNoCopy, CFStringRef};
use security_framework::certificate::SecCertificate;
use security_framework::identity::SecIdentity;
use security_framework::os::macos::keychain::SecKeychain;
use security_framework_sys::import_export::{
    SEC_KEY_IMPORT_EXPORT_PARAMS_VERSION, SecItemImport, SecItemImportExportKeyParameters, SecPKCS12Import,
    kSecFormatOpenSSL, kSecFormatPKCS12, kSecImportExportPassphrase, kSecImportItemIdentity,
};
use security_framework_sys::item::kSecAttrIsPermanent;
use vietmail_core_types::{CryptoFeature, ErrorCode, InputField};
use zeroize::{Zeroize, Zeroizing};

use super::{cert_store, der};

#[link(name = "Security", kind = "framework")]
unsafe extern "C" {
    static kSecAttrIsSensitive: CFStringRef;
}

unsafe extern "C" {
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
}

/// `RTLD_DEFAULT` of macOS.
const RTLD_DEFAULT: *mut c_void = ptr::without_provenance_mut(usize::MAX - 1);

/// `SecExternalItemType`.
const PRIVATE_KEY: u32 = 1;
const AGGREGATE: u32 = 5;

const SUCCESS: i32 = 0;
const PASSPHRASE_REQUIRED: i32 = -25260;
const PKCS12_VERIFY_FAILURE: i32 = -25264;
const AUTH_FAILED: i32 = -25293;
const DUPLICATE_ITEM: i32 = -25299;

/// `id-PBES2`, the encryption of files the file keychain's own decoder cannot open.
const PBES2: &[u8] = &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x05, 0x0D];

/// Runs `f` on `password` as a string that borrows `buf`, then wipes `buf` in place, whatever `f`
/// returned. The length is kept so the wipe can be checked.
fn with_password<T>(password: &str, buf: &mut Vec<u16>, f: impl FnOnce(&CFString) -> T) -> Option<T> {
    buf.zeroize();
    // UTF-16 never needs more code units than UTF-8 has bytes: reserving first means the buffer
    // is never reallocated, so no unwiped copy is left behind.
    buf.reserve(password.len());
    buf.extend(password.encode_utf16());
    let out = isize::try_from(buf.len()).ok().and_then(|len| {
        // SAFETY: `buf` holds `len` code units and outlives the string, which is dropped at the
        // end of this closure; the null allocator leaves the buffer to `buf`.
        let string = unsafe { CFStringCreateWithCharactersNoCopy(kCFAllocatorDefault, buf.as_ptr(), len, kCFAllocatorNull) };
        if string.is_null() {
            return None;
        }
        // SAFETY: a non-null string comes with one reference, owned here.
        Some(f(&unsafe { CFString::wrap_under_create_rule(string) }))
    });
    buf.as_mut_slice().zeroize();
    out
}

/// `SecItemImport`: into `target` with keys that cannot be exported again, or only into memory.
fn import_item(
    data: &[u8],
    format: u32,
    kind: u32,
    password: Option<&CFString>,
    target: Option<&SecKeychain>,
) -> Result<Vec<CFType>, i32> {
    let data = CFData::from_buffer(data);
    // Leaving `kSecAttrIsExtractable` out is what makes the key non-exportable.
    // SAFETY: both are constants of the framework.
    let attributes = unsafe {
        CFArray::from_CFTypes(&[
            CFString::wrap_under_get_rule(kSecAttrIsPermanent),
            CFString::wrap_under_get_rule(kSecAttrIsSensitive),
        ])
    };
    let parameters = SecItemImportExportKeyParameters {
        version: SEC_KEY_IMPORT_EXPORT_PARAMS_VERSION,
        flags: 0,
        passphrase: password.map_or(ptr::null(), TCFType::as_CFTypeRef),
        alertTitle: ptr::null(),
        alertPrompt: ptr::null(),
        accessRef: ptr::null_mut(),
        keyUsage: ptr::null(),
        keyAttributes: if target.is_some() { attributes.as_concrete_TypeRef() } else { ptr::null() },
    };
    let (mut format, mut kind) = (format, kind);
    let mut items: CFArrayRef = ptr::null();
    // SAFETY: every reference is alive for the call and the out-pointers are locals; the array is
    // owned below.
    let status = unsafe {
        SecItemImport(
            data.as_concrete_TypeRef(),
            ptr::null(),
            &mut format,
            &mut kind,
            0,
            &parameters,
            target.map_or(ptr::null_mut(), TCFType::as_concrete_TypeRef),
            &mut items,
        )
    };
    let items = if items.is_null() {
        Vec::new()
    } else {
        // SAFETY: a non-null array comes with one reference, owned here; it holds Core Foundation
        // objects.
        unsafe { CFArray::<CFType>::wrap_under_create_rule(items) }.iter().map(|item| item.clone()).collect()
    };
    if status == SUCCESS { Ok(items) } else { Err(status) }
}

/// The option of `SecPKCS12Import` that keeps the result out of every keychain. It came with the
/// decoder for current files in macOS 15; an older macOS would ignore the option, so without the
/// symbol that decoder is not used.
fn memory_only_option() -> Option<CFString> {
    // SAFETY: looks a constant up in the libraries already loaded; the name is NUL-terminated.
    let symbol = unsafe { dlsym(RTLD_DEFAULT, c"kSecImportToMemoryOnly".as_ptr()) }.cast::<CFStringRef>();
    if symbol.is_null() {
        return None;
    }
    // SAFETY: the symbol is a `const CFStringRef` of the framework.
    unsafe {
        let option = *symbol;
        (!option.is_null()).then(|| CFString::wrap_under_get_rule(option))
    }
}

/// The identities of a PKCS#12 file, in memory only.
fn identities_in_memory(pfx: &[u8], password: &CFString, memory_only: CFString) -> Result<Vec<SecIdentity>, i32> {
    // SAFETY: a constant of the framework.
    let passphrase = unsafe { CFString::wrap_under_get_rule(kSecImportExportPassphrase) };
    let options = CFDictionary::from_CFType_pairs(&[
        (passphrase, password.as_CFType()),
        (memory_only, CFBoolean::true_value().into_CFType()),
    ]);
    let data = CFData::from_buffer(pfx);
    let mut items: CFArrayRef = ptr::null();
    // SAFETY: both references are alive for the call; the array is owned below.
    let status = unsafe { SecPKCS12Import(data.as_concrete_TypeRef(), options.as_concrete_TypeRef(), &mut items) };
    if status != SUCCESS {
        return Err(status);
    }
    if items.is_null() {
        return Ok(Vec::new());
    }
    // SAFETY: the array comes with one reference, owned here; its items are dictionaries with
    // string keys, and the key looked up is a constant of the framework.
    unsafe {
        let items = CFArray::<CFDictionary<CFString, CFType>>::wrap_under_create_rule(items);
        let key = CFString::wrap_under_get_rule(kSecImportItemIdentity);
        Ok(items.iter().filter_map(|item| item.find(&key).and_then(|v| v.downcast::<SecIdentity>())).collect())
    }
}

/// Accepts what is already there: importing the same file again succeeds, as on Windows.
fn stored<T>(result: Result<T, i32>) -> Result<(), ErrorCode> {
    match result {
        Ok(_) | Err(DUPLICATE_ITEM) => Ok(()),
        Err(_) => Err(cert_store()),
    }
}

/// Puts an identity that lives in memory into `target`, its key non-exportable.
fn store_identity(identity: &SecIdentity, target: &SecKeychain) -> Result<SecCertificate, ErrorCode> {
    let certificate = identity.certificate().map_err(|_| cert_store())?;
    let key = identity.private_key().map_err(|_| cert_store())?.external_representation().ok_or_else(cert_store)?;
    // RSA keys come out as PKCS#1, elliptic curve ones as a bare point and secret.
    let key = match key.bytes().first() {
        Some(0x30) => Zeroizing::new(key.bytes().to_vec()),
        _ => der::ec_private_key(key.bytes()).ok_or(ErrorCode::CryptoUnsupported { feature: CryptoFeature::KeyType })?,
    };
    stored(import_item(&key, kSecFormatOpenSSL, PRIVATE_KEY, None, Some(target)))?;
    stored(certificate.add_to_keychain(Some(target.clone())).map_err(|e| e.code()))?;
    Ok(certificate)
}

/// Imports `pfx` into `target`. The certificates it held, in the order of the file.
pub fn import(pfx: &[u8], password: &str, buf: &mut Vec<u16>, target: &SecKeychain) -> Result<Vec<Vec<u8>>, ErrorCode> {
    with_password(password, buf, |password| {
        let certificates = match import_item(pfx, kSecFormatPKCS12, AGGREGATE, Some(password), None) {
            Ok(items) => {
                let certificates: Vec<_> = items.iter().filter_map(CFType::downcast::<SecCertificate>).collect();
                stored(import_item(pfx, kSecFormatPKCS12, AGGREGATE, Some(password), Some(target)))?;
                // A key that was already there stops that import before the certificates.
                for certificate in &certificates {
                    stored(certificate.add_to_keychain(Some(target.clone())).map_err(|e| e.code()))?;
                }
                certificates
            }
            Err(status) => {
                let Some(memory_only) = memory_only_option() else {
                    // This decoder reports a cipher it does not know as a wrong password.
                    return Err(if pfx.windows(PBES2.len()).any(|w| w == PBES2) {
                        ErrorCode::CryptoUnsupported { feature: CryptoFeature::Algorithm }
                    } else {
                        parse_error(status)
                    });
                };
                identities_in_memory(pfx, password, memory_only)
                    .map_err(parse_error)?
                    .iter()
                    .map(|identity| store_identity(identity, target))
                    .collect::<Result<_, _>>()?
            }
        };
        Ok(certificates.iter().map(SecCertificate::to_der).collect())
    })
    .ok_or(ErrorCode::CryptoMalformed)?
}

fn parse_error(status: i32) -> ErrorCode {
    match status {
        PKCS12_VERIFY_FAILURE | AUTH_FAILED | PASSPHRASE_REQUIRED => ErrorCode::InvalidInput { field: InputField::Password },
        _ => ErrorCode::CryptoMalformed,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]
mod tests {
    use super::*;

    #[test]
    fn password_buffer_is_wiped_in_place_without_reallocation() {
        const PASSWORD: &str = "mật-khẩu-thử";
        let mut buf = Vec::new();
        let seen = with_password(PASSWORD, &mut buf, |p| p.to_string()).unwrap();
        assert_eq!(seen, PASSWORD);
        assert_eq!(buf.len(), PASSWORD.encode_utf16().count());
        assert!(buf.iter().all(|&c| c == 0));
    }
}
