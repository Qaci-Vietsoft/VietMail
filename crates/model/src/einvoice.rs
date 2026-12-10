//! Vietnamese electronic invoices in XML (Thông tư 78/2021/TT-BTC, Nghị định 123/2020/NĐ-CP):
//! reading the business content of an attached file, and the summary table export.
//!
//! The file is hostile input. It is read with `roxmltree` with DTDs off (no entity of any kind
//! is ever expanded, nothing local or remote is ever opened), and any `<!DOCTYPE` is refused
//! even when empty. At most [`MAX_EINVOICE_BYTES`], [`MAX_DEPTH`] levels and [`MAX_NODES`]
//! nodes are read.

use base64::Engine as _;
use roxmltree::{Document, Node, ParsingOptions};
use vietmail_core_types::{EInvoiceParty, EInvoiceSignatures, EInvoiceSummary, ErrorCode, InputField, LimitKind};

pub const MAX_EINVOICE_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_DEPTH: usize = 32;
const MAX_NODES: u32 = 200_000;
/// Longest text kept from one field.
const MAX_FIELD_CHARS: usize = 400;
const MAX_CERTIFICATES: usize = 16;
const MAX_CERTIFICATE_BASE64: usize = 128 * 1024;

/// DER certificates from one XML signature's KeyInfo.
#[derive(Debug, Default, PartialEq, Eq)]
pub enum EmbeddedCertificates {
    #[default]
    Missing,
    Malformed,
    Der(Vec<Vec<u8>>),
}

/// Certificates in the seller and tax authority signature blocks.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct EInvoiceCertificates {
    pub seller: EmbeddedCertificates,
    pub tax_authority: EmbeddedCertificates,
}

fn certificates(block: Option<Node<'_, '_>>, signer: &str) -> EmbeddedCertificates {
    let Some(signer) = block.and_then(|node| child(node, signer)) else { return EmbeddedCertificates::Missing };
    let named = |node: &Node<'_, '_>, name: &str| node.is_element() && node.tag_name().name() == name;
    let mut signatures = signer.descendants().filter(|n| named(n, "Signature"));
    let Some(signature) = signatures.next() else { return EmbeddedCertificates::Missing };
    // A role with ambiguous signatures must not get attributed to an arbitrary certificate.
    if signatures.next().is_some() {
        return EmbeddedCertificates::Malformed;
    }
    let entries = signature.children().filter(|n| named(n, "KeyInfo"))
        .flat_map(|n| n.children().filter(|n| named(n, "X509Data")))
        .flat_map(|n| n.children().filter(|n| named(n, "X509Certificate")));
    let mut chain = Vec::new();
    for entry in entries {
        if chain.len() >= MAX_CERTIFICATES || entry.children().any(|node| node.is_element()) {
            return EmbeddedCertificates::Malformed;
        }
        let base64: Vec<u8> = entry.children().filter(Node::is_text).filter_map(|node| node.text())
            .flat_map(str::bytes).filter(|byte| !byte.is_ascii_whitespace()).take(MAX_CERTIFICATE_BASE64 + 1).collect();
        if base64.is_empty() || base64.len() > MAX_CERTIFICATE_BASE64 {
            return EmbeddedCertificates::Malformed;
        }
        let Ok(der) = base64::engine::general_purpose::STANDARD.decode(base64) else {
            return EmbeddedCertificates::Malformed;
        };
        chain.push(der);
    }
    if chain.is_empty() { EmbeddedCertificates::Missing } else { EmbeddedCertificates::Der(chain) }
}


fn invalid() -> ErrorCode {
    ErrorCode::InvalidInput { field: InputField::EInvoice }
}

fn too_big() -> ErrorCode {
    ErrorCode::LimitExceeded { limit: LimitKind::EInvoiceSize }
}

/// The first child element named `name` (namespace ignored: issuers differ).
fn child<'a, 'i>(node: Node<'a, 'i>, name: &str) -> Option<Node<'a, 'i>> {
    node.children().find(|n| n.is_element() && n.tag_name().name() == name)
}

fn path<'a, 'i>(node: Node<'a, 'i>, names: &[&str]) -> Option<Node<'a, 'i>> {
    names.iter().try_fold(node, |n, name| child(n, name))
}

/// The trimmed text of an element: control characters dropped, length bounded.
fn text(node: Option<Node<'_, '_>>) -> Option<String> {
    let raw = node?.text()?;
    let clean: String = raw.trim().chars().filter(|c| !c.is_control()).take(MAX_FIELD_CHARS).collect();
    (!clean.is_empty()).then_some(clean)
}

fn party(node: Option<Node<'_, '_>>) -> EInvoiceParty {
    EInvoiceParty {
        name: node.and_then(|n| text(child(n, "Ten"))).unwrap_or_default(),
        tax_code: node.and_then(|n| text(child(n, "MST"))),
    }
}

/// A `Signature` with the parts XMLDSig requires.
fn signature_shape(sig: Node<'_, '_>) -> bool {
    let signed_info = child(sig, "SignedInfo");
    let digest = signed_info.and_then(|s| child(s, "Reference")).and_then(|r| child(r, "DigestValue"));
    signed_info.is_some() && digest.is_some() && text(child(sig, "SignatureValue")).is_some()
}

fn signatures(invoice: Node<'_, '_>) -> EInvoiceSignatures {
    let Some(block) = child(invoice, "DSCKS") else { return EInvoiceSignatures::default() };
    let signed = |who: &str| child(block, who).is_some_and(|n| n.descendants().any(|d| d.is_element() && d.tag_name().name() == "Signature"));
    let all: Vec<Node<'_, '_>> = block.descendants().filter(|d| d.is_element() && d.tag_name().name() == "Signature").collect();
    EInvoiceSignatures {
        seller_signed: signed("NBan"),
        tax_authority_signed: signed("CQT"),
        well_formed: !all.is_empty() && all.iter().all(|s| signature_shape(*s)),
    }
}

/// Reads one invoice file.
///
/// # Errors
/// `limit_exceeded { e_invoice_size }` over 2 MiB or 32 levels deep; `invalid_input
/// { e_invoice }` for a file that is not UTF-8 XML, declares a DTD, has no `HDon`, or lacks
/// the series, number, date, seller or total.
pub fn parse_einvoice(bytes: &[u8]) -> Result<EInvoiceSummary, ErrorCode> {
    parse(bytes, |_| ()).map(|(summary, ())| summary)
}

/// Reads an invoice and extracts certificates in the same bounded XML parse.
///
/// # Errors
/// As [`parse_einvoice`]. Invalid certificate encodings are reported per signer.
pub fn parse_einvoice_with_certificates(bytes: &[u8]) -> Result<(EInvoiceSummary, EInvoiceCertificates), ErrorCode> {
    parse(bytes, |invoice| {
        let block = child(invoice, "DSCKS");
        EInvoiceCertificates { seller: certificates(block, "NBan"), tax_authority: certificates(block, "CQT") }
    })
}

fn parse<T>(bytes: &[u8], extract: impl FnOnce(Node<'_, '_>) -> T) -> Result<(EInvoiceSummary, T), ErrorCode> {
    if bytes.len() > MAX_EINVOICE_BYTES {
        return Err(too_big());
    }
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    let xml = std::str::from_utf8(bytes).map_err(|_| invalid())?;
    if xml.to_ascii_uppercase().contains("<!DOCTYPE") || xml.contains("<!ENTITY") {
        return Err(invalid());
    }
    let options = ParsingOptions { allow_dtd: false, nodes_limit: MAX_NODES, ..ParsingOptions::default() };
    let doc = Document::parse_with_options(xml, options).map_err(|e| match e {
        roxmltree::Error::NodesLimitReached => too_big(),
        _ => invalid(),
    })?;
    // One pass in document order (parents first), so a hostile nesting costs linear time.
    let mut depths = vec![0usize; doc.descendants().count()];
    for n in doc.descendants() {
        let parent = n.parent().and_then(|p| depths.get(p.id().get_usize()).copied()).unwrap_or(0);
        let depth = parent + usize::from(n.is_element());
        if depth > MAX_DEPTH {
            return Err(too_big());
        }
        if let Some(slot) = depths.get_mut(n.id().get_usize()) {
            *slot = depth;
        }
    }
    // The invoice itself, or wrapped in a tax authority message (`TDiep/DLieu/HDon`).
    let invoice = doc.descendants().find(|n| n.is_element() && n.tag_name().name() == "HDon").ok_or_else(invalid)?;
    let data = child(invoice, "DLHDon").ok_or_else(invalid)?;
    let general = child(data, "TTChung").ok_or_else(invalid)?;
    let content = child(data, "NDHDon").ok_or_else(invalid)?;
    let seller = party(child(content, "NBan"));
    let summary = EInvoiceSummary {
        form_no: text(child(general, "KHMSHDon")),
        series: text(child(general, "KHHDon")).ok_or_else(invalid)?,
        number: text(child(general, "SHDon")).ok_or_else(invalid)?,
        issued_on: text(child(general, "NLap")).ok_or_else(invalid)?,
        currency: text(child(general, "DVTTe")),
        buyer: party(child(content, "NMua")),
        total: text(path(content, &["TToan", "TgTTTBSo"])).ok_or_else(invalid)?,
        total_in_words: text(path(content, &["TToan", "TgTTTBChu"])),
        tax_authority_code: text(child(invoice, "MCCQT")),
        signatures: signatures(invoice),
        seller,
    };
    if summary.seller.name.is_empty() && summary.seller.tax_code.is_none() {
        return Err(invalid());
    }
    Ok((summary, extract(invoice)))
}

/// One CSV cell: quoted, and a leading `= + - @` neutralised so a spreadsheet never runs it
/// as a formula.
fn cell(value: &str) -> String {
    let guarded = if value.starts_with(['=', '+', '-', '@', '\t', '\r']) { format!("'{value}") } else { value.to_owned() };
    format!("\"{}\"", guarded.replace('"', "\"\""))
}

/// The summary table (bảng kê) of several invoices as CSV, UTF-8 with a BOM so spreadsheet
/// programs read Vietnamese correctly, CRLF line endings.
#[must_use]
pub fn einvoice_csv(invoices: &[EInvoiceSummary]) -> String {
    let mut out = String::from("\u{feff}");
    out.push_str(
        "\"Mẫu số\",\"Ký hiệu\",\"Số hóa đơn\",\"Ngày lập\",\"Người bán\",\"MST người bán\",\"Người mua\",\"MST người mua\",\
         \"Tổng tiền\",\"Tiền tệ\",\"Mã CQT\",\"Người bán đã ký\",\"CQT đã ký\"\r\n",
    );
    for i in invoices {
        let yes = |b: bool| if b { "có" } else { "không" };
        let row = [
            i.form_no.as_deref().unwrap_or(""),
            &i.series,
            &i.number,
            &i.issued_on,
            &i.seller.name,
            i.seller.tax_code.as_deref().unwrap_or(""),
            &i.buyer.name,
            i.buyer.tax_code.as_deref().unwrap_or(""),
            &i.total,
            i.currency.as_deref().unwrap_or(""),
            i.tax_authority_code.as_deref().unwrap_or(""),
            yes(i.signatures.seller_signed),
            yes(i.signatures.tax_authority_signed),
        ];
        out.push_str(&row.iter().map(|v| cell(v)).collect::<Vec<_>>().join(","));
        out.push_str("\r\n");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r##"<?xml version="1.0" encoding="UTF-8"?>
<HDon>
  <DLHDon Id="data">
    <TTChung>
      <PBan>2.0.1</PBan><THDon>Hóa đơn giá trị gia tăng</THDon>
      <KHMSHDon>1</KHMSHDon><KHHDon>C26TAA</KHHDon><SHDon>0001234</SHDon>
      <NLap>2026-12-08</NLap><DVTTe>VND</DVTTe>
    </TTChung>
    <NDHDon>
      <NBan><Ten>Công ty TNHH Phần mềm Việt</Ten><MST>0101234567</MST></NBan>
      <NMua><Ten>Công ty CP Thương mại An Bình</Ten><MST>0309876543-001</MST></NMua>
      <TToan><TgTTTBSo>11000000</TgTTTBSo><TgTTTBChu>Mười một triệu đồng chẵn</TgTTTBChu></TToan>
    </NDHDon>
  </DLHDon>
  <MCCQT>00A1B2C3D4E5F60718293A4B5C6D7E8F90</MCCQT>
  <DSCKS>
    <NBan><Signature xmlns="http://www.w3.org/2000/09/xmldsig#"><SignedInfo><Reference URI="#data"><DigestValue>q83v</DigestValue></Reference></SignedInfo><SignatureValue>AbC=</SignatureValue></Signature></NBan>
    <NMua/>
  </DSCKS>
</HDon>"##;

    #[test]
    fn a_tt78_invoice_is_read_with_its_signature_state() {
        let s = parse_einvoice(SAMPLE.as_bytes()).unwrap_or_default();
        assert_eq!((s.series.as_str(), s.number.as_str(), s.issued_on.as_str()), ("C26TAA", "0001234", "2026-12-08"));
        assert_eq!(s.seller.tax_code.as_deref(), Some("0101234567"));
        assert_eq!(s.buyer.tax_code.as_deref(), Some("0309876543-001"));
        assert_eq!(s.total, "11000000");
        assert_eq!(s.form_no.as_deref(), Some("1"));
        assert!(s.tax_authority_code.is_some());
        assert_eq!(s.signatures, EInvoiceSignatures { seller_signed: true, tax_authority_signed: false, well_formed: true });
        // With a byte order mark, as some issuers write it.
        let bom = [b"\xEF\xBB\xBF".as_slice(), SAMPLE.as_bytes()].concat();
        assert_eq!(parse_einvoice(&bom), Ok(s));
    }

    #[test]
    fn dtds_entities_and_bombs_are_refused_without_reading_anything() {
        let xxe = r#"<?xml version="1.0"?><!DOCTYPE foo [<!ENTITY xxe SYSTEM "file:///C:/Windows/win.ini">]><HDon>&xxe;</HDon>"#;
        assert_eq!(parse_einvoice(xxe.as_bytes()), Err(invalid()));
        let empty_doctype = SAMPLE.replacen("<HDon>", "<!doctype HDon><HDon>", 1);
        assert_eq!(parse_einvoice(empty_doctype.as_bytes()), Err(invalid()));
        let laughs = r#"<!DOCTYPE l [<!ENTITY a "aaaa"><!ENTITY b "&a;&a;&a;&a;">]><HDon>&b;</HDon>"#;
        assert_eq!(parse_einvoice(laughs.as_bytes()), Err(invalid()));
        let deep = format!("{}{}", "<a>".repeat(40), "</a>".repeat(40));
        assert_eq!(parse_einvoice(deep.as_bytes()), Err(too_big()));
        // The deepest nesting that fits in the size limit is refused quickly.
        let n = 150_000;
        let deepest = format!("{}{}", "<a>".repeat(n), "</a>".repeat(n));
        let started = std::time::Instant::now();
        assert!(parse_einvoice(deepest.as_bytes()).is_err());
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
        assert_eq!(parse_einvoice(&vec![b' '; MAX_EINVOICE_BYTES + 1]), Err(too_big()));
        assert_eq!(parse_einvoice(b"\xff\xfe<HDon/>"), Err(invalid()));
        // Well-formed XML that is not an invoice, or lacks the number.
        assert_eq!(parse_einvoice(b"<Order><Id>1</Id></Order>"), Err(invalid()));
        assert_eq!(parse_einvoice(SAMPLE.replace("<SHDon>0001234</SHDon>", "").as_bytes()), Err(invalid()));
    }

    #[test]
    fn a_broken_signature_is_reported_as_such() {
        let broken = SAMPLE.replace("<SignatureValue>AbC=</SignatureValue>", "");
        let s = parse_einvoice(broken.as_bytes()).unwrap_or_default();
        assert!(s.signatures.seller_signed && !s.signatures.well_formed);
        let unsigned = SAMPLE.split("<DSCKS>").next().unwrap_or_default().to_owned() + "</HDon>";
        assert_eq!(parse_einvoice(unsigned.as_bytes()).map(|s| s.signatures), Ok(EInvoiceSignatures::default()));
    }

    #[test]
    fn embedded_certs_are_bounded_and_scoped_to_signature_key_info() {
        let entry = "<KeyInfo><X509Data><X509Certificate> YW\n Jj </X509Certificate></X509Data></KeyInfo>";
        let xml = SAMPLE.replace("</Signature>", &format!("{entry}</Signature>"));
        let (summary, certs) = parse_einvoice_with_certificates(xml.as_bytes()).unwrap();
        assert_eq!(summary, parse_einvoice(SAMPLE.as_bytes()).unwrap());
        assert_eq!(certs.seller, EmbeddedCertificates::Der(vec![b"abc".to_vec()]));
        assert_eq!(certs.tax_authority, EmbeddedCertificates::Missing);

        let outside = SAMPLE.replace("</DLHDon>", &format!("{entry}</DLHDon>"));
        assert_eq!(parse_einvoice_with_certificates(outside.as_bytes()).unwrap().1, EInvoiceCertificates::default());
        let malformed = xml.replace("YW\n Jj", "YW<Extra/>Jj");
        assert_eq!(parse_einvoice_with_certificates(malformed.as_bytes()).unwrap().1.seller, EmbeddedCertificates::Malformed);
        let excessive = xml.replace("YW\n Jj", &"A".repeat(MAX_CERTIFICATE_BASE64 + 1));
        assert_eq!(parse_einvoice_with_certificates(excessive.as_bytes()).unwrap().1.seller, EmbeddedCertificates::Malformed);
    }

    #[test]
    fn the_csv_export_never_carries_a_formula() {
        let mut s = parse_einvoice(SAMPLE.as_bytes()).unwrap_or_default();
        s.buyer.name = "=HYPERLINK(\"http://evil\",\"x\")".into();
        let csv = einvoice_csv(&[s]);
        assert!(csv.starts_with('\u{feff}'));
        assert!(csv.contains("\"'=HYPERLINK(\"\"http://evil\"\",\"\"x\"\")\""), "{csv}");
        assert!(csv.contains("\"C26TAA\",\"0001234\",\"2026-12-08\""));
        assert_eq!(csv.lines().count(), 2);
    }
}
