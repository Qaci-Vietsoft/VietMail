//! CMS `EnvelopedData` (AES-CBC) and `AuthEnvelopedData` (AES-GCM, RFC 5083 / 5084).
//!
//! Encryption uses RSA key transport (PKCS #1 v1.5, what Outlook and Thunderbird accept) to every
//! recipient certificate; the sender's own certificate belongs in the list so the Sent copy stays
//! readable. Decryption hands the wrapped key to `ports::KeyProvider` (Windows CNG
//! `NCryptDecrypt`): the private key never enters the process, and the content key and the
//! plaintext live in wiped-on-drop buffers.

use aes::cipher::{BlockModeDecrypt, BlockModeEncrypt, KeyIvInit, block_padding::Pkcs7};
use aes_gcm::aead::{Aead, KeyInit, Payload};
use cms::content_info::{CmsVersion, ContentInfo};
use cms::enveloped_data::{
    EncryptedContentInfo, EnvelopedData, KeyTransRecipientInfo, OriginatorInfo, RecipientIdentifier, RecipientInfo,
    RecipientInfos,
};
use const_oid::ObjectIdentifier;
use der::asn1::{OctetString, SetOfVec};
use der::{Any, Decode, Encode};
use rsa::Pkcs1v15Encrypt;
use spki::AlgorithmIdentifierOwned;
use vietmail_core_types::{CryptoAlgorithm, CryptoFeature, ErrorCode, PlatformService};
use vietmail_ports::{KeyEncryptionAlgorithm, KeyInfo, KeyProvider, SecretBytes};
use x509_cert::attr::Attributes;
use zeroize::Zeroizing;

use crate::cert::{self, PublicKey};
use crate::{ber, oids};

/// The content cipher for an outgoing message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContentCipher {
    /// `EnvelopedData` with AES-256-CBC: every S/MIME client reads it.
    Aes256Cbc,
    /// `AuthEnvelopedData` with AES-256-GCM: authenticated, for recipients whose
    /// `SMIMECapabilities` announce it.
    Aes256Gcm,
}

/// `AuthEnvelopedData` (RFC 5083); not modelled by the `cms` crate.
#[derive(Clone, Debug, der::Sequence)]
struct AuthEnvelopedData {
    version: CmsVersion,
    #[asn1(context_specific = "0", tag_mode = "IMPLICIT", constructed = "true", optional = "true")]
    originator_info: Option<OriginatorInfo>,
    recip_infos: RecipientInfos,
    auth_encrypted_content: EncryptedContentInfo,
    #[asn1(context_specific = "1", tag_mode = "IMPLICIT", constructed = "true", optional = "true")]
    auth_attrs: Option<Attributes>,
    mac: OctetString,
    #[asn1(context_specific = "2", tag_mode = "IMPLICIT", constructed = "true", optional = "true")]
    unauth_attrs: Option<Attributes>,
}

const GCM_NONCE_LEN: usize = 12;
const GCM_TAG_LEN: u8 = 16;

fn default_icv_len() -> u8 {
    12
}

/// `GCMParameters` (RFC 5084): `aes-ICVlen` defaults to 12.
#[derive(Clone, Debug, der::Sequence)]
struct GcmParameters {
    nonce: OctetString,
    #[asn1(default = "default_icv_len")]
    icv_len: u8,
}

fn malformed<E>(_: E) -> ErrorCode {
    ErrorCode::CryptoMalformed
}

fn random(len: usize) -> Result<Zeroizing<Vec<u8>>, ErrorCode> {
    let mut b = Zeroizing::new(vec![0u8; len]);
    rand_core::RngCore::try_fill_bytes(&mut rand_core::OsRng, &mut b)
        .map_err(|_| ErrorCode::PlatformFailure { service: PlatformService::RandomNumbers })?;
    Ok(b)
}

/// Encrypts `entity` (a complete MIME entity) to every certificate in `recipients` and returns
/// the DER `ContentInfo`.
///
/// # Errors
/// `crypto_weak_algorithm { rsa_key_too_short }` for a recipient key under 2048 bits;
/// `crypto_unsupported { key_type }` for a non-RSA recipient; `crypto_malformed` for a bad
/// certificate.
pub fn encrypt(entity: &[u8], recipients: &[&[u8]], cipher: ContentCipher) -> Result<Vec<u8>, ErrorCode> {
    let cek = random(32)?;
    let mut infos = Vec::with_capacity(recipients.len());
    for der in recipients {
        let certificate = cert::parse(der)?;
        let PublicKey::Rsa(key) = cert::public_key(&certificate)? else {
            return Err(ErrorCode::CryptoUnsupported { feature: CryptoFeature::KeyType });
        };
        let wrapped = key
            .encrypt(&mut rand_core::OsRng, Pkcs1v15Encrypt, &cek)
            .map_err(|_| ErrorCode::PlatformFailure { service: PlatformService::RandomNumbers })?;
        infos.push(RecipientInfo::Ktri(KeyTransRecipientInfo {
            version: CmsVersion::V0,
            rid: RecipientIdentifier::IssuerAndSerialNumber(cert::issuer_and_serial(&certificate)),
            key_enc_alg: AlgorithmIdentifierOwned { oid: oids::RSA_ENCRYPTION, parameters: Some(Any::null()) },
            enc_key: OctetString::new(wrapped).map_err(malformed)?,
        }));
    }
    let recip_infos = RecipientInfos(SetOfVec::try_from(infos).map_err(malformed)?);

    let (content_type, content) = match cipher {
        ContentCipher::Aes256Cbc => {
            let iv = random(16)?;
            let ct = cbc::Encryptor::<aes::Aes256>::new_from_slices(&cek, &iv)
                .map_err(malformed)?
                .encrypt_padded_vec::<Pkcs7>(entity);
            let env = EnvelopedData {
                version: CmsVersion::V0,
                originator_info: None,
                recip_infos,
                encrypted_content: EncryptedContentInfo {
                    content_type: oids::ID_DATA,
                    content_enc_alg: AlgorithmIdentifierOwned {
                        oid: oids::AES256_CBC,
                        parameters: Some(Any::encode_from(&OctetString::new(iv.to_vec()).map_err(malformed)?).map_err(malformed)?),
                    },
                    encrypted_content: Some(OctetString::new(ct).map_err(malformed)?),
                },
                unprotected_attrs: None,
            };
            (oids::ID_ENVELOPED_DATA, Any::encode_from(&env).map_err(malformed)?)
        }
        ContentCipher::Aes256Gcm => {
            let nonce = random(GCM_NONCE_LEN)?;
            let params = GcmParameters { nonce: OctetString::new(nonce.to_vec()).map_err(malformed)?, icv_len: GCM_TAG_LEN };
            let gcm = aes_gcm::Aes256Gcm::new_from_slice(&cek).map_err(malformed)?;
            let nonce_arr: [u8; GCM_NONCE_LEN] = nonce.as_slice().try_into().map_err(malformed)?;
            // No authenticated attributes: the AAD is empty (RFC 5083 section 2.2).
            let mut sealed = gcm
                .encrypt(&aes_gcm::Nonce::from(nonce_arr), Payload { msg: entity, aad: &[] })
                .map_err(malformed)?;
            let tag = sealed.split_off(sealed.len().saturating_sub(usize::from(GCM_TAG_LEN)));
            let env = AuthEnvelopedData {
                version: CmsVersion::V0,
                originator_info: None,
                recip_infos,
                auth_encrypted_content: EncryptedContentInfo {
                    content_type: oids::ID_DATA,
                    content_enc_alg: AlgorithmIdentifierOwned {
                        oid: oids::AES256_GCM,
                        parameters: Some(Any::encode_from(&params).map_err(malformed)?),
                    },
                    encrypted_content: Some(OctetString::new(sealed).map_err(malformed)?),
                },
                auth_attrs: None,
                mac: OctetString::new(tag).map_err(malformed)?,
                unauth_attrs: None,
            };
            (oids::ID_AUTH_ENVELOPED_DATA, Any::encode_from(&env).map_err(malformed)?)
        }
    };
    ContentInfo { content_type, content }.to_der().map_err(malformed)
}

/// Whether the DER `ContentInfo` holds encrypted content (as opposed to opaque signed-data).
#[must_use]
pub fn is_encrypted(der: &[u8]) -> bool {
    ber::to_der(der)
        .ok()
        .and_then(|d| ContentInfo::from_der(&d).ok())
        .is_some_and(|ci| ci.content_type == oids::ID_ENVELOPED_DATA || ci.content_type == oids::ID_AUTH_ENVELOPED_DATA)
}

#[derive(Clone, Copy)]
enum Mode {
    Cbc,
    Gcm,
}

/// `(mode, key length)` of a content-encryption algorithm.
fn content_algorithm(oid: &ObjectIdentifier) -> Result<(Mode, usize), ErrorCode> {
    match *oid {
        oids::AES128_CBC => Ok((Mode::Cbc, 16)),
        oids::AES192_CBC => Ok((Mode::Cbc, 24)),
        oids::AES256_CBC => Ok((Mode::Cbc, 32)),
        oids::AES128_GCM => Ok((Mode::Gcm, 16)),
        oids::AES192_GCM => Ok((Mode::Gcm, 24)),
        oids::AES256_GCM => Ok((Mode::Gcm, 32)),
        oids::DES_EDE3_CBC | oids::RC2_CBC | oids::DES_CBC => {
            Err(ErrorCode::CryptoWeakAlgorithm { algorithm: CryptoAlgorithm::LegacyCipher })
        }
        _ => Err(ErrorCode::CryptoUnsupported { feature: CryptoFeature::Algorithm }),
    }
}

/// `RSAES-OAEP-params` (RFC 4055); absent fields default to SHA-1.
#[derive(Clone, Debug, der::Sequence)]
struct OaepParams {
    #[asn1(context_specific = "0", tag_mode = "EXPLICIT", optional = "true")]
    hash: Option<AlgorithmIdentifierOwned>,
    #[asn1(context_specific = "1", tag_mode = "EXPLICIT", optional = "true")]
    mask_gen: Option<AlgorithmIdentifierOwned>,
    #[asn1(context_specific = "2", tag_mode = "EXPLICIT", optional = "true")]
    p_source: Option<AlgorithmIdentifierOwned>,
}

fn key_transport(oid: &ObjectIdentifier, params: Option<&Any>) -> Result<KeyEncryptionAlgorithm, ErrorCode> {
    match *oid {
        oids::RSA_ENCRYPTION => Ok(KeyEncryptionAlgorithm::RsaPkcs1v15),
        oids::RSAES_OAEP => {
            let hash = match params {
                Some(p) => p.decode_as::<OaepParams>().map_err(malformed)?.hash.map(|h| h.oid),
                None => None,
            };
            match hash {
                None | Some(oids::SHA1) => Ok(KeyEncryptionAlgorithm::RsaOaepSha1),
                Some(oids::SHA256) => Ok(KeyEncryptionAlgorithm::RsaOaepSha256),
                Some(_) => Err(ErrorCode::CryptoUnsupported { feature: CryptoFeature::Algorithm }),
            }
        }
        _ => Err(ErrorCode::CryptoUnsupported { feature: CryptoFeature::Algorithm }),
    }
}

/// The recipient entry addressed to one of `keys`, with that key.
fn find_recipient<'a, 'k>(infos: &'a RecipientInfos, keys: &'k [KeyInfo]) -> Option<(&'a KeyTransRecipientInfo, &'k KeyInfo)> {
    for info in infos.0.iter() {
        let RecipientInfo::Ktri(ktri) = info else { continue };
        for key in keys {
            let Ok(c) = cert::parse(&key.public) else { continue };
            let hit = match &ktri.rid {
                RecipientIdentifier::IssuerAndSerialNumber(ias) => cert::is_named_by(&c, ias),
                RecipientIdentifier::SubjectKeyIdentifier(ski) => cert::subject_key_id(&c).as_deref() == Some(ski.0.as_bytes()),
            };
            if hit {
                return Some((ktri, key));
            }
        }
    }
    None
}

/// Decrypts S/MIME `EnvelopedData` or `AuthEnvelopedData` (DER or BER) with one of the user's
/// keys and returns the inner MIME entity, wiped on drop.
///
/// # Errors
/// `crypto_no_decryption_key` when no recipient entry names one of `keys`;
/// `crypto_weak_algorithm { legacy_cipher }` for 3DES / RC2 / DES; `crypto_decryption_failed`
/// for a wrong key, bad padding or a failed GCM tag; `crypto_malformed` / `crypto_unsupported`.
pub fn decrypt(der_in: &[u8], provider: &dyn KeyProvider, keys: &[KeyInfo]) -> Result<SecretBytes, ErrorCode> {
    let der = ber::to_der(der_in)?;
    let ci = ContentInfo::from_der(&der).map_err(malformed)?;
    let (recip_infos, eci, mac) = match ci.content_type {
        oids::ID_ENVELOPED_DATA => {
            let env: EnvelopedData = ci.content.decode_as().map_err(malformed)?;
            (env.recip_infos, env.encrypted_content, None)
        }
        oids::ID_AUTH_ENVELOPED_DATA => {
            let env: AuthEnvelopedData = ci.content.decode_as().map_err(malformed)?;
            if env.auth_attrs.is_some() {
                // Authenticated attributes would enter the AAD; no client we know sends them.
                return Err(ErrorCode::CryptoUnsupported { feature: CryptoFeature::Algorithm });
            }
            (env.recip_infos, env.auth_encrypted_content, Some(env.mac))
        }
        _ => return Err(ErrorCode::CryptoMalformed),
    };
    let (mode, key_len) = content_algorithm(&eci.content_enc_alg.oid)?;
    let (ktri, key) = find_recipient(&recip_infos, keys).ok_or(ErrorCode::CryptoNoDecryptionKey)?;
    let scheme = key_transport(&ktri.key_enc_alg.oid, ktri.key_enc_alg.parameters.as_ref())?;
    let cek = provider.decrypt_key(&key.handle, scheme, ktri.enc_key.as_bytes())?;
    if cek.len() != key_len {
        return Err(ErrorCode::CryptoDecryptionFailed);
    }
    let ciphertext = eci.encrypted_content.as_ref().ok_or(ErrorCode::CryptoMalformed)?.as_bytes();
    let params = eci.content_enc_alg.parameters.as_ref().ok_or(ErrorCode::CryptoMalformed)?;
    let plain = match (mode, mac) {
        (Mode::Cbc, None) => {
            let iv = params.decode_as::<OctetString>().map_err(malformed)?;
            let out = match key_len {
                16 => cbc::Decryptor::<aes::Aes128>::new_from_slices(&cek, iv.as_bytes())
                    .map_err(malformed)?
                    .decrypt_padded_vec::<Pkcs7>(ciphertext),
                24 => cbc::Decryptor::<aes::Aes192>::new_from_slices(&cek, iv.as_bytes())
                    .map_err(malformed)?
                    .decrypt_padded_vec::<Pkcs7>(ciphertext),
                _ => cbc::Decryptor::<aes::Aes256>::new_from_slices(&cek, iv.as_bytes())
                    .map_err(malformed)?
                    .decrypt_padded_vec::<Pkcs7>(ciphertext),
            };
            out.map_err(|_| ErrorCode::CryptoDecryptionFailed)?
        }
        (Mode::Gcm, Some(mac)) => {
            let gp = params.decode_as::<GcmParameters>().map_err(malformed)?;
            let nonce: [u8; GCM_NONCE_LEN] = gp
                .nonce
                .as_bytes()
                .try_into()
                .map_err(|_| ErrorCode::CryptoUnsupported { feature: CryptoFeature::Algorithm })?;
            if gp.icv_len != GCM_TAG_LEN || mac.as_bytes().len() != usize::from(GCM_TAG_LEN) {
                return Err(ErrorCode::CryptoUnsupported { feature: CryptoFeature::Algorithm });
            }
            let mut sealed = Vec::with_capacity(ciphertext.len() + mac.as_bytes().len());
            sealed.extend_from_slice(ciphertext);
            sealed.extend_from_slice(mac.as_bytes());
            let payload = Payload { msg: &sealed, aad: &[] };
            let nonce = aes_gcm::Nonce::from(nonce);
            match key_len {
                16 => aes_gcm::Aes128Gcm::new_from_slice(&cek).map_err(malformed)?.decrypt(&nonce, payload),
                24 => aes_gcm::AesGcm::<aes::Aes192, aes_gcm::aead::consts::U12>::new_from_slice(&cek)
                    .map_err(malformed)?
                    .decrypt(&nonce, payload),
                _ => aes_gcm::Aes256Gcm::new_from_slice(&cek).map_err(malformed)?.decrypt(&nonce, payload),
            }
            .map_err(|_| ErrorCode::CryptoDecryptionFailed)?
        }
        // GCM without a MAC, or CBC inside AuthEnvelopedData.
        _ => return Err(ErrorCode::CryptoMalformed),
    };
    Ok(Zeroizing::new(plain))
}
