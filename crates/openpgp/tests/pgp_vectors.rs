//! OpenPGP against GnuPG 2.4 vectors (`testdata/crypto/generate.sh`) and round trips.
//!
//! `SoftAgent` stands in for `gpg-agent`: it holds the throw-away test secret keys and answers
//! only the two private-key questions of `ports::KeyProvider` (sign a digest, unwrap a session
//! key). The Assuan transport to the real agent is tested in `platform-win`.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use std::sync::Mutex;

use pgp::composed::{Deserializable, PlainSessionKey, SignedSecretKey};
use pgp::crypto::hash::HashAlgorithm;
use pgp::types::{
    DecryptionKey, EskType, KeyDetails, Mpi, Password, PkeskBytes, PlainSecretParams, SecretParams, SignatureBytes,
    SigningKey,
};
use vietmail_core_types::{
    CryptoAlgorithm, EmailAddress, ErrorCode, RecipientKeyProblem, SignatureCoverage, SignatureStatus,
    UnverifiableReason, UtcTimestamp,
};
use vietmail_mime_codec::{ParseLimits, SecurePart, SignatureProtocol, secure_parts};
use vietmail_openpgp::{
    KeyOrigin, KeyTrust, OwnKey, PublicKeyring, VerifyContext, certificate_fingerprint, decrypt, encrypt_entity,
    sign_entity, verify_detached,
};
use vietmail_ports::{KeyEncryptionAlgorithm, KeyHandle, KeyInfo, KeyProvider, SecretBytes, SignatureAlgorithm};
use zeroize::Zeroizing;

/// 2027-06-01T00:00:00Z: after the fixture keys were made, before they expire (2035).
const NOW: UtcTimestamp = UtcTimestamp::from_unix_seconds(1_811_808_000);

fn fx(name: &str) -> Vec<u8> {
    let path = format!("{}/../../testdata/crypto/pgp/{name}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02X}")).collect()
}

/// Software stand-in for `gpg-agent`, keyed like the agent by one handle per (sub)key.
struct SoftAgent {
    keys: Vec<SignedSecretKey>,
    calls: Mutex<Vec<String>>,
}

impl SoftAgent {
    fn with(names: &[&str]) -> Self {
        let keys = names.iter().map(|n| SignedSecretKey::from_reader_single(fx(&format!("{n}.sec.asc")).as_slice()).unwrap().0).collect();
        Self { keys, calls: Mutex::new(Vec::new()) }
    }

    /// Handles of the signing key and the encryption subkey of `name`'s certificate.
    fn handles(&self, index: usize) -> (KeyHandle, KeyHandle) {
        let k = &self.keys[index];
        let enc = k.secret_subkeys.iter().find(|s| s.key.algorithm().can_encrypt()).unwrap();
        let sign = k.primary_key.fingerprint(); // the fixtures sign with their primary key
        (KeyHandle(hex(sign.as_bytes())), KeyHandle(hex(enc.key.fingerprint().as_bytes())))
    }

    fn pad(m: &Mpi, len: usize) -> Vec<u8> {
        let b = m.as_ref();
        let mut out = vec![0u8; len.saturating_sub(b.len())];
        out.extend_from_slice(b);
        out
    }
}

impl KeyProvider for SoftAgent {
    fn list_keys(&self) -> Result<Vec<KeyInfo>, ErrorCode> {
        Ok(Vec::new())
    }

    fn sign_digest(&self, key: &KeyHandle, algorithm: SignatureAlgorithm, digest: &[u8]) -> Result<Vec<u8>, ErrorCode> {
        self.calls.lock().unwrap().push(format!("sign {algorithm:?}"));
        for k in &self.keys {
            if hex(k.primary_key.fingerprint().as_bytes()) == key.0 {
                let sig = SigningKey::sign(&k.primary_key, &Password::empty(), HashAlgorithm::Sha256, digest).unwrap();
                return Ok(match sig {
                    SignatureBytes::Mpis(m) if m.len() == 2 => [Self::pad(&m[0], 32), Self::pad(&m[1], 32)].concat(),
                    SignatureBytes::Mpis(m) => m[0].as_ref().to_vec(),
                    SignatureBytes::Native(b) => b.to_vec(),
                });
            }
        }
        Err(ErrorCode::CryptoNoDecryptionKey)
    }

    fn decrypt_key(&self, key: &KeyHandle, algorithm: KeyEncryptionAlgorithm, wrapped: &[u8]) -> Result<SecretBytes, ErrorCode> {
        self.calls.lock().unwrap().push(format!("decrypt {algorithm:?}"));
        let sub = self
            .keys
            .iter()
            .flat_map(|k| k.secret_subkeys.iter())
            .find(|s| hex(s.key.fingerprint().as_bytes()) == key.0)
            .ok_or(ErrorCode::CryptoNoDecryptionKey)?;
        match algorithm {
            KeyEncryptionAlgorithm::RsaPkcs1v15 => {
                let values = PkeskBytes::Rsa { mpi: Mpi::from_slice(wrapped) };
                let sk = sub.key.decrypt(&Password::empty(), &values, EskType::V3_4).unwrap().unwrap();
                let PlainSessionKey::V3_4 { sym_alg, key } = &sk else { panic!() };
                let sum = key.as_ref().iter().fold(0u16, |a, b| a.wrapping_add(u16::from(*b)));
                Ok(Zeroizing::new([&[u8::from(*sym_alg)][..], key.as_ref(), &sum.to_be_bytes()].concat()))
            }
            KeyEncryptionAlgorithm::X25519 => {
                let SecretParams::Plain(PlainSecretParams::ECDH(pgp::crypto::ecdh::SecretKey::Curve25519Legacy(s))) =
                    sub.key.secret_params()
                else {
                    panic!("not cv25519")
                };
                let eph: [u8; 32] = wrapped[1..].try_into().unwrap(); // 0x40 prefix, as gpg-agent sees it
                let shared = x25519_dalek::StaticSecret::from(*s.as_bytes()).diffie_hellman(&x25519_dalek::PublicKey::from(eph));
                Ok(Zeroizing::new(shared.as_bytes().to_vec()))
            }
            _ => Err(ErrorCode::CryptoMalformed),
        }
    }
}

fn addr(a: &str) -> Vec<EmailAddress> {
    vec![EmailAddress { name: None, addr: a.to_owned() }]
}

fn ring(keys: &[(&str, KeyOrigin, bool)]) -> PublicKeyring {
    let mut r = PublicKeyring::default();
    for (name, origin, confirm) in keys {
        let fps = r.add(&fx(&format!("{name}.pub.asc")), *origin).unwrap();
        if *confirm {
            r.confirm(&fps[0]).unwrap();
        }
    }
    r
}

fn ctx<'a>(from: &'a [EmailAddress], keyring: &'a PublicKeyring) -> VerifyContext<'a> {
    VerifyContext { from, keyring, now: NOW, coverage: SignatureCoverage::Whole }
}

// ---- email-encryption › Unified status (OpenPGP half)

#[test]
fn gnupg_signature_by_a_confirmed_key_is_verified() {
    let keyring = ring(&[("alice", KeyOrigin::Imported, true)]);
    let from = addr("alice@example.com");
    let v = verify_detached(&fx("entity.txt"), &fx("entity.alice.sig"), &ctx(&from, &keyring)).unwrap();
    assert_eq!(v.report.status, SignatureStatus::Verified);
    assert!(!v.report.revocation_checked, "no revocation service was consulted");
    assert_eq!(v.signer.as_deref(), Some(certificate_fingerprint(&fx("alice.pub.asc")).unwrap().as_str()));
}

#[test]
fn a_collected_key_whose_fingerprint_is_unconfirmed_only_gives_valid_untrusted_signer() {
    let mut keyring = ring(&[("alice", KeyOrigin::Collected, false)]);
    let from = addr("alice@example.com");
    let entry = &keyring.entries[0];
    assert_eq!((entry.trust, entry.origin), (KeyTrust::Unverified, KeyOrigin::Collected));
    let v = verify_detached(&fx("entity.txt"), &fx("entity.alice.sig"), &ctx(&from, &keyring)).unwrap();
    assert_eq!(v.report.status, SignatureStatus::ValidUntrustedSigner);
    // Seeing the key again (a newer copy) never upgrades trust by itself.
    keyring.add(&fx("alice.pub.asc"), KeyOrigin::Collected).unwrap();
    assert_eq!(keyring.entries[0].trust, KeyTrust::Unverified);
    let fp = keyring.entries[0].fingerprint.clone();
    keyring.confirm(&fp).unwrap();
    let v = verify_detached(&fx("entity.txt"), &fx("entity.alice.sig"), &ctx(&from, &keyring)).unwrap();
    assert_eq!(v.report.status, SignatureStatus::Verified);
}

#[test]
fn tampered_unknown_signer_and_from_mismatch_are_never_verified() {
    let keyring = ring(&[("alice", KeyOrigin::Imported, true)]);
    let from = addr("alice@example.com");
    let mut changed = fx("entity.txt");
    *changed.last_mut().unwrap() ^= 1;
    assert_eq!(
        verify_detached(&changed, &fx("entity.alice.sig"), &ctx(&from, &keyring)).unwrap().report.status,
        SignatureStatus::Tampered
    );
    let empty = PublicKeyring::default();
    assert_eq!(
        verify_detached(&fx("entity.txt"), &fx("entity.alice.sig"), &ctx(&from, &empty)).unwrap().report.status,
        SignatureStatus::Unverifiable { reason: UnverifiableReason::MissingSignerKey }
    );
    let mallory = addr("mallory@example.com");
    assert_eq!(
        verify_detached(&fx("entity.txt"), &fx("entity.alice.sig"), &ctx(&mallory, &keyring)).unwrap().report.status,
        SignatureStatus::Unverifiable { reason: UnverifiableReason::SignerMismatchesFrom }
    );
}

// ---- email-encryption › Từ chối thuật toán yếu và thiếu MDC (OpenPGP half)

#[test]
fn sha1_and_short_rsa_signatures_are_refused_with_a_crypto_error() {
    let keyring = ring(&[("bob", KeyOrigin::Imported, true), ("weak", KeyOrigin::Imported, true)]);
    let bob = addr("bob@example.com");
    assert_eq!(
        verify_detached(&fx("entity.txt"), &fx("entity.bob-sha1.sig"), &ctx(&bob, &keyring)),
        Err(ErrorCode::CryptoWeakAlgorithm { algorithm: CryptoAlgorithm::Sha1 })
    );
    let weak = addr("weak@example.com");
    assert_eq!(
        verify_detached(&fx("entity.txt"), &fx("entity.weak.sig"), &ctx(&weak, &keyring)),
        Err(ErrorCode::CryptoWeakAlgorithm { algorithm: CryptoAlgorithm::RsaKeyTooShort })
    );
}

/// The binary packets of an armored message.
fn dearmor(armored: &[u8]) -> Vec<u8> {
    let mut d = pgp::armor::Dearmor::new(armored);
    let mut out = Vec::new();
    std::io::Read::read_to_end(&mut d, &mut out).unwrap();
    out
}

/// Splits packets with definite lengths (old and new format): `(tag, whole packet bytes)`.
fn packets(mut b: &[u8]) -> Vec<(u8, Vec<u8>)> {
    let mut out = Vec::new();
    while !b.is_empty() {
        let (tag, hdr, len) = if b[0] & 0x40 != 0 {
            match b[1] {
                l @ 0..=191 => (b[0] & 0x3f, 2, usize::from(l)),
                l @ 192..=223 => (b[0] & 0x3f, 3, ((usize::from(l) - 192) << 8) + usize::from(b[2]) + 192),
                255 => (b[0] & 0x3f, 6, u32::from_be_bytes(b[2..6].try_into().unwrap()) as usize),
                _ => break, // partial lengths: the data packet, not needed here
            }
        } else {
            let tag = (b[0] >> 2) & 0x0f;
            match b[0] & 3 {
                0 => (tag, 2, usize::from(b[1])),
                1 => (tag, 3, usize::from(u16::from_be_bytes([b[1], b[2]]))),
                2 => (tag, 5, u32::from_be_bytes(b[1..5].try_into().unwrap()) as usize),
                _ => break,
            }
        };
        out.push((tag, b[..hdr + len].to_vec()));
        b = &b[hdr + len..];
    }
    out
}

#[test]
fn a_packet_without_mdc_is_refused_before_any_key_is_used() {
    // GnuPG's session-key packets for Bob, followed by a legacy SED packet (tag 9, no MDC).
    let real = dearmor(&fx("entity.alice-to-bob.asc"));
    let mut forged: Vec<u8> = packets(&real).into_iter().filter(|(t, _)| *t == 1).flat_map(|(_, p)| p).collect();
    assert!(!forged.is_empty());
    forged.extend_from_slice(&[0xC9, 40]);
    forged.extend_from_slice(&[0x5A; 40]);

    let agent = SoftAgent::with(&["bob"]);
    let (sign, dec) = agent.handles(0);
    let bob_pub = fx("bob.pub.asc");
    let own = OwnKey { provider: &agent, certificate: &bob_pub, signing: &sign, decryption: &dec };
    let keyring = PublicKeyring::default();
    let from = addr("alice@example.com");
    assert_eq!(decrypt(&forged, &own, &ctx(&from, &keyring)).unwrap_err(), ErrorCode::CryptoMissingMdc);
    assert!(agent.calls.lock().unwrap().is_empty(), "gpg-agent is never asked to decrypt for an SED packet");
}

// ---- email-encryption › Ký và mã hóa PGP/MIME qua gpg-agent trên Windows

#[test]
fn truncated_ciphertext_never_releases_plaintext_even_with_the_recipient_key() {
    use proptest::prelude::*;

    let ciphertext = dearmor(&fx("entity.alice-to-bob.asc"));
    let agent = SoftAgent::with(&["bob"]);
    let (signing, decryption) = agent.handles(0);
    let cert = fx("bob.pub.asc");
    let own = OwnKey { provider: &agent, certificate: &cert, signing: &signing, decryption: &decryption };
    let from = addr("alice@example.com");
    let keyring = PublicKeyring::default();
    let context = ctx(&from, &keyring);
    assert!(decrypt(&ciphertext, &own, &context).is_ok());
    proptest!(|(cut in 0..ciphertext.len())| {
        prop_assert!(decrypt(&ciphertext[..cut], &own, &context).is_err());
    });
}

#[test]
fn gnupg_signed_and_encrypted_mail_decrypts_through_the_agent_for_every_recipient() {
    let keyring = ring(&[("alice", KeyOrigin::Imported, true)]);
    let from = addr("alice@example.com");
    // Bob (RSA, PKCS #1 session key) and Alice's own copy (Curve25519 ECDH).
    for (name, algo) in [("bob", "decrypt RsaPkcs1v15"), ("alice", "decrypt X25519")] {
        let agent = SoftAgent::with(&[name]);
        let (sign, dec) = agent.handles(0);
        let cert = fx(&format!("{name}.pub.asc"));
        let own = OwnKey { provider: &agent, certificate: &cert, signing: &sign, decryption: &dec };
        let out = decrypt(&fx("entity.alice-to-bob.asc"), &own, &ctx(&from, &keyring)).unwrap();
        assert_eq!(out.entity.as_slice(), fx("entity.txt").as_slice(), "{name}");
        assert_eq!(out.signature.unwrap().unwrap().report.status, SignatureStatus::Verified);
        assert_eq!(*agent.calls.lock().unwrap(), vec![algo.to_owned()], "one PKDECRYPT, nothing else");
    }
}

#[test]
fn sending_signs_and_encrypts_for_the_recipient_and_a_copy_for_the_sender() {
    let agent = SoftAgent::with(&["alice", "bob"]);
    let (a_sign, a_dec) = agent.handles(0);
    let (b_sign, b_dec) = agent.handles(1);
    let (alice_pub, bob_pub) = (fx("alice.pub.asc"), fx("bob.pub.asc"));
    let alice = OwnKey { provider: &agent, certificate: &alice_pub, signing: &a_sign, decryption: &a_dec };
    let bob = OwnKey { provider: &agent, certificate: &bob_pub, signing: &b_sign, decryption: &b_dec };
    let entity = fx("entity.txt");

    let wrapped = encrypt_entity(&entity, &[&bob_pub], &alice, true).unwrap();
    let SecurePart::PgpEncrypted { data } = secure_parts(&wrapped, &ParseLimits::default()).unwrap().remove(0) else {
        panic!("not multipart/encrypted")
    };
    let keyring = ring(&[("alice", KeyOrigin::Imported, true)]);
    let from = addr("alice@example.com");
    for own in [&bob, &alice] {
        let out = decrypt(&data, own, &ctx(&from, &keyring)).unwrap();
        assert_eq!(out.entity.as_slice(), entity.as_slice());
        assert_eq!(out.signature.unwrap().unwrap().report.status, SignatureStatus::Verified);
    }
    assert!(agent.calls.lock().unwrap().contains(&"sign Ed25519".to_owned()));

    let signed = sign_entity(&entity, &alice).unwrap();
    let SecurePart::Signed { protocol: SignatureProtocol::OpenPgp, content, signature } =
        secure_parts(&signed, &ParseLimits::default()).unwrap().remove(0)
    else {
        panic!("not multipart/signed")
    };
    assert_eq!(content, entity);
    assert_eq!(verify_detached(&content, &signature, &ctx(&from, &keyring)).unwrap().report.status, SignatureStatus::Verified);
}

#[test]
fn encryption_needs_a_confirmed_recipient_key() {
    let mut keyring = PublicKeyring::default();
    assert_eq!(
        keyring.encryption_key("bob@example.com").unwrap_err(),
        ErrorCode::CryptoRecipientKey { address: "bob@example.com".into(), problem: RecipientKeyProblem::Missing }
    );
    let fps = keyring.add(&fx("bob.pub.asc"), KeyOrigin::Collected).unwrap();
    assert_eq!(
        keyring.encryption_key("Bob@Example.com").unwrap_err(),
        ErrorCode::CryptoRecipientKey { address: "Bob@Example.com".into(), problem: RecipientKeyProblem::Unconfirmed }
    );
    keyring.confirm(&fps[0]).unwrap();
    assert_eq!(keyring.encryption_key("bob@example.com").unwrap().fingerprint, fps[0]);
    let json = serde_json::to_string(&keyring).unwrap();
    assert_eq!(serde_json::from_str::<PublicKeyring>(&json).unwrap(), keyring);
}

/// Writes this crate's output for a manual check with GnuPG:
/// `VIETMAIL_PGP_DUMP=<dir> cargo test -p vietmail-openpgp -- --ignored dump`.
#[test]
#[ignore = "manual interoperability check against GnuPG"]
fn dump_for_gnupg_interop() {
    let dir = std::env::var("VIETMAIL_PGP_DUMP").unwrap();
    let agent = SoftAgent::with(&["alice"]);
    let (s, d) = agent.handles(0);
    let (alice_pub, bob_pub) = (fx("alice.pub.asc"), fx("bob.pub.asc"));
    let alice = OwnKey { provider: &agent, certificate: &alice_pub, signing: &s, decryption: &d };
    let entity = fx("entity.txt");
    std::fs::write(format!("{dir}/own-signed.eml"), sign_entity(&entity, &alice).unwrap()).unwrap();
    std::fs::write(format!("{dir}/own-encrypted.eml"), encrypt_entity(&entity, &[&bob_pub], &alice, true).unwrap()).unwrap();
}
