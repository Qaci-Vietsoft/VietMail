//! Private-key operations on `SecKey`.
#![allow(unsafe_code)]

use std::ptr;

use core_foundation::base::{CFType, TCFType};
use core_foundation::data::{CFData, CFDataRef};
use core_foundation::dictionary::CFDictionary;
use core_foundation::error::{CFError, CFErrorRef};
use core_foundation::string::CFString;
use security_framework::certificate::SecCertificate;
use security_framework::key::{Algorithm, SecKey};
use security_framework_sys::item::{
    kSecAttrKeyClass, kSecAttrKeyClassPublic, kSecAttrKeyType, kSecAttrKeyTypeECSECPrimeRandom,
};
use security_framework_sys::key::{
    SecKeyCopyKeyExchangeResult, SecKeyCreateDecryptedData, SecKeyCreateSignature, SecKeyCreateWithData,
};
use vietmail_core_types::ErrorCode;
use zeroize::Zeroizing;

use super::verdict::key_operation_error;

unsafe extern "C" {
    /// CommonCrypto, part of the system library every program is linked with.
    fn CC_SHA1(data: *const u8, len: u32, digest: *mut u8) -> *mut u8;
}

/// The upper-case hex SHA-1 of a certificate: its handle, as on Windows.
pub fn thumbprint(certificate: &SecCertificate) -> Option<String> {
    let der = certificate.to_der();
    let mut digest = [0u8; 20];
    let len = u32::try_from(der.len()).ok()?;
    // SAFETY: `der` holds `len` bytes and `digest` the 20 a SHA-1 needs.
    unsafe { CC_SHA1(der.as_ptr(), len, digest.as_mut_ptr()) };
    Some(digest.iter().map(|b| format!("{b:02X}")).collect())
}

/// The outcome of a key operation: its data, or `fallback` unless the error asks the user for
/// something.
fn outcome(data: CFDataRef, error: CFErrorRef, fallback: ErrorCode) -> Result<CFData, ErrorCode> {
    // SAFETY: a non-null error comes with one reference, owned here.
    let error = (!error.is_null()).then(|| unsafe { CFError::wrap_under_create_rule(error) });
    if data.is_null() {
        return Err(match error {
            Some(e) => key_operation_error(&e.domain().to_string(), e.code() as i64, fallback),
            None => fallback,
        });
    }
    // SAFETY: non-null data comes with one reference, owned here.
    Ok(unsafe { CFData::wrap_under_create_rule(data) })
}

pub fn sign(key: &SecKey, algorithm: Algorithm, digest: &[u8], fallback: ErrorCode) -> Result<Vec<u8>, ErrorCode> {
    let digest = CFData::from_buffer(digest);
    let mut error: CFErrorRef = ptr::null_mut();
    // SAFETY: the key and the digest are alive for the call; the results are owned by `outcome`.
    let signature =
        unsafe { SecKeyCreateSignature(key.as_concrete_TypeRef(), algorithm.into(), digest.as_concrete_TypeRef(), &mut error) };
    outcome(signature, error, fallback).map(|d| d.bytes().to_vec())
}

pub fn decrypt(key: &SecKey, algorithm: Algorithm, wrapped: &[u8], fallback: ErrorCode) -> Result<Zeroizing<Vec<u8>>, ErrorCode> {
    let wrapped = CFData::from_buffer(wrapped);
    let mut error: CFErrorRef = ptr::null_mut();
    // SAFETY: the key and the input are alive for the call; the results are owned by `outcome`.
    let plain =
        unsafe { SecKeyCreateDecryptedData(key.as_concrete_TypeRef(), algorithm.into(), wrapped.as_concrete_TypeRef(), &mut error) };
    outcome(plain, error, fallback).map(|d| Zeroizing::new(d.bytes().to_vec()))
}

/// The ECDH shared secret (the X coordinate) with the uncompressed point `peer`.
pub fn agree(key: &SecKey, peer: &[u8], fallback: ErrorCode) -> Result<Zeroizing<Vec<u8>>, ErrorCode> {
    // SAFETY: all four are constants of the framework.
    let attributes: CFDictionary<CFString, CFType> = unsafe {
        CFDictionary::from_CFType_pairs(&[
            (CFString::wrap_under_get_rule(kSecAttrKeyType), CFString::wrap_under_get_rule(kSecAttrKeyTypeECSECPrimeRandom).into_CFType()),
            (CFString::wrap_under_get_rule(kSecAttrKeyClass), CFString::wrap_under_get_rule(kSecAttrKeyClassPublic).into_CFType()),
        ])
    };
    let point = CFData::from_buffer(peer);
    let mut error: CFErrorRef = ptr::null_mut();
    // SAFETY: the point and the attributes are alive for the call; the results are owned below.
    let public = unsafe { SecKeyCreateWithData(point.as_concrete_TypeRef(), attributes.as_concrete_TypeRef().cast(), &mut error) };
    if public.is_null() {
        return outcome(ptr::null(), error, fallback).map(|_| Zeroizing::default());
    }
    // SAFETY: a non-null key comes with one reference, owned here.
    let public = unsafe { SecKey::wrap_under_create_rule(public) };
    let parameters = CFDictionary::<CFString, CFType>::from_CFType_pairs(&[]);
    let mut error: CFErrorRef = ptr::null_mut();
    // SAFETY: both keys and the empty parameters are alive for the call; the results are owned by
    // `outcome`.
    let secret = unsafe {
        SecKeyCopyKeyExchangeResult(
            key.as_concrete_TypeRef(),
            Algorithm::ECDHKeyExchangeStandard.into(),
            public.as_concrete_TypeRef(),
            parameters.as_concrete_TypeRef().cast(),
            &mut error,
        )
    };
    outcome(secret, error, fallback).map(|d| Zeroizing::new(d.bytes().to_vec()))
}
