//! The invoice query uses the same trust anchors configured for S/MIME.
#![cfg(any(windows, target_os = "macos"))]
#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

use std::sync::Arc;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, DnType, IsCa, KeyPair, KeyUsagePurpose};
use vietmail_core_types::{AccountId, MessageId, UtcTimestamp};
use vietmail_engine::{EInvoiceCertificateChecks, EInvoiceCertificateStatus as Status, Query, QueryResult};
use vietmail_host::seed::{MemorySecrets, Seed, SeedMessage};
use vietmail_host::{Host, HostOptions};

const ADDRESS: &str = "ap@company.example";

fn ca(common_name: &str, depth: u8) -> CertificateParams {
    let mut params = CertificateParams::default();
    params.distinguished_name.push(DnType::CommonName, common_name);
    params.is_ca = IsCa::Ca(BasicConstraints::Constrained(depth));
    params.key_usages.push(KeyUsagePurpose::KeyCertSign);
    params
}

fn signature(certificates: &[&str]) -> String {
    let entries =
        certificates.iter().map(|text| format!("<X509Certificate>{text}</X509Certificate>")).collect::<String>();
    format!(
        "<Signature><SignedInfo><Reference><DigestValue>x</DigestValue></Reference></SignedInfo><SignatureValue>eA==</SignatureValue><KeyInfo><X509Data>{entries}</X509Data></KeyInfo></Signature>"
    )
}

fn invoice(number: u32, seller: &str, tax: &str) -> String {
    format!(
        "<HDon><DLHDon><TTChung><KHHDon>C26TAA</KHHDon><SHDon>{number}</SHDon><NLap>2026-12-08</NLap></TTChung><NDHDon><NBan><Ten>VietMail Test Seller</Ten></NBan><TToan><TgTTTBSo>100</TgTTTBSo></TToan></NDHDon></DLHDon><DSCKS><NBan>{seller}</NBan><CQT>{tax}</CQT></DSCKS></HDon>"
    )
}

async fn checks(host: &Host, account: AccountId, message: MessageId) -> EInvoiceCertificateChecks {
    let QueryResult::EInvoices { invoices } = host.engine().query(Query::EInvoices { account, message }).await.unwrap()
    else {
        panic!("expected invoice attachments");
    };
    assert_eq!(invoices.len(), 1);
    assert!(invoices[0].summary.is_some());
    invoices[0].certificate_checks.clone().unwrap()
}

#[tokio::test]
async fn invoice_chain_checks_cover_both_signers_custom_roots_expiry_and_invalid_certificates() {
    let root = CertifiedIssuer::self_signed(ca("VietMail Invoice Root", 1), KeyPair::generate().unwrap()).unwrap();
    let intermediate =
        CertifiedIssuer::signed_by(ca("VietMail Invoice Intermediate", 0), KeyPair::generate().unwrap(), &root)
            .unwrap();
    let mut leaf = CertificateParams::default();
    leaf.distinguished_name.push(DnType::CommonName, "Invoice Seller");
    // Vietnamese invoice certificates need a signing key, not the S/MIME email-protection EKU.
    leaf.key_usages.push(KeyUsagePurpose::ContentCommitment);
    let key = KeyPair::generate().unwrap();
    let valid = leaf.signed_by(&key, &intermediate).unwrap();
    leaf.distinguished_name.push(DnType::CommonName, "Tax Authority");
    let tax = leaf.signed_by(&KeyPair::generate().unwrap(), &intermediate).unwrap();
    leaf.not_after = rcgen::date_time_ymd(2001, 1, 1);
    let expired = leaf.signed_by(&key, &intermediate).unwrap();

    let root_b64 = STANDARD.encode(root.der());
    let intermediate_b64 = STANDARD.encode(intermediate.der());
    // XMLDSig allows KeyInfo certificates in an arbitrary order and with line folding.
    let wrap = |value: &[u8]| {
        let encoded = STANDARD.encode(value);
        encoded.as_bytes().chunks(64).map(|line| std::str::from_utf8(line).unwrap()).collect::<Vec<_>>().join("\n ")
    };
    let seller = wrap(valid.der());
    let tax = wrap(tax.der());
    let expired = STANDARD.encode(expired.der());
    let valid_signature = signature(&[&root_b64, &seller, &intermediate_b64]);
    let tax_signature = signature(&[&tax, &intermediate_b64]);
    let invalid_der = STANDARD.encode(b"not an X.509 certificate");
    let dir = tempfile::tempdir().unwrap();
    let store = Seed::open(dir.path()).unwrap();
    let (account, inbox) = store.account(ADDRESS).unwrap();
    let add = |number: u32, seller: &str, tax: &str| {
        let xml = invoice(number, seller, tax);
        let raw = format!(
            "From: vendor@company.example\r\nTo: {ADDRESS}\r\nSubject: Invoice {number}\r\nMessage-ID: <{number}@company.example>\r\nMIME-Version: 1.0\r\nContent-Type: application/xml; name=invoice.xml\r\nContent-Disposition: attachment; filename=invoice.xml\r\nContent-Transfer-Encoding: base64\r\n\r\n{}\r\n",
            wrap(xml.as_bytes()).replace("\n ", "\r\n")
        );
        store
            .message(
                account,
                inbox,
                &SeedMessage {
                    from: "vendor@company.example",
                    subject: "Invoice",
                    received_at: UtcTimestamp::from_millis(0),
                    raw: raw.as_bytes(),
                    keywords: &[],
                },
            )
            .unwrap()
    };
    let good = add(1, &valid_signature, &tax_signature);
    let bad = add(2, &signature(&["??invalid"]), &signature(&[&invalid_der]));
    let old = add(3, &signature(&[&expired, &intermediate_b64]), "");
    drop(store);

    #[cfg(windows)]
    let mut options = HostOptions::windows(dir.path().to_owned(), false);
    #[cfg(target_os = "macos")]
    let mut options = HostOptions::macos(dir.path().to_owned(), false);
    options.secrets = Arc::new(MemorySecrets::default());
    let host = Host::open(options).await.unwrap();
    let untrusted = checks(&host, account, good).await;
    assert_eq!(untrusted.seller.status, Status::Untrusted);
    assert_eq!(untrusted.tax_authority.status, Status::Untrusted);
    let roots = dir.path().join("trust-anchors");
    std::fs::create_dir(&roots).unwrap();
    std::fs::write(roots.join("neac-test-ca.pem"), root.pem()).unwrap();
    let verified = checks(&host, account, good).await;
    assert_eq!(verified.seller.status, Status::Valid);
    assert_eq!(verified.tax_authority.status, Status::Valid);
    assert!(verified.seller.signer.unwrap().subject.contains("Invoice Seller"));
    assert!(verified.tax_authority.signer.unwrap().subject.contains("Tax Authority"));
    assert!(!verified.seller.revocation_checked);
    let malformed = checks(&host, account, bad).await;
    assert_eq!(malformed.seller.status, Status::Malformed);
    assert_eq!(malformed.tax_authority.status, Status::Malformed);
    let old = checks(&host, account, old).await;
    assert_eq!(old.seller.status, Status::Expired);
    assert_eq!(old.tax_authority.status, Status::Missing);
}
