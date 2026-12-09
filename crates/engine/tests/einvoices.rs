//! suite-integrations › Vietnamese Electronic Invoice (XML) Detection and Structured Preview.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

mod support;

use support::{FakeServer, Flavor, HOUR_MS, Harness, T0};
use vietmail_core_types::{ErrorCode, InputField, MailboxRole, UtcTimestamp};
use vietmail_engine::{Query, QueryResult, ReportFormat};

const ME: &str = "ketoan@company.example";

const INVOICE: &str = r##"<?xml version="1.0" encoding="UTF-8"?>
<HDon><DLHDon Id="d"><TTChung><KHMSHDon>1</KHMSHDon><KHHDon>C26TAA</KHHDon><SHDon>0001234</SHDon><NLap>2026-12-08</NLap><DVTTe>VND</DVTTe></TTChung>
<NDHDon><NBan><Ten>Công ty TNHH Phần mềm Việt</Ten><MST>0101234567</MST></NBan><NMua><Ten>Công ty CP An Bình</Ten><MST>0309876543</MST></NMua>
<TToan><TgTTTBSo>11000000</TgTTTBSo><TgTTTBChu>Mười một triệu đồng</TgTTTBChu></TToan></NDHDon></DLHDon>
<MCCQT>00A1B2C3</MCCQT>
<DSCKS><NBan><Signature><SignedInfo><Reference URI="#d"><DigestValue>q8</DigestValue></Reference></SignedInfo><SignatureValue>Ab=</SignatureValue></Signature></NBan></DSCKS></HDon>"##;

const XXE: &str = r#"<?xml version="1.0"?><!DOCTYPE foo [<!ENTITY xxe SYSTEM "file:///C:/Windows/win.ini">]><HDon>&xxe;</HDon>"#;

fn mail_with_xml(subject: &str, name: &str, xml: &str) -> Vec<u8> {
    use base64::Engine as _;
    format!(
        "From: hoadon@vendor.example\r\nTo: {ME}\r\nSubject: {subject}\r\nMessage-ID: <{}@v>\r\nDate: Tue, 8 Dec 2026 08:00:00 +0700\r\n\
MIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"M\"\r\n\r\n--M\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nKính gửi quý khách hóa đơn.\r\n\
--M\r\nContent-Type: text/xml; name=\"{name}\"\r\nContent-Disposition: attachment; filename=\"{name}\"\r\nContent-Transfer-Encoding: base64\r\n\r\n{}\r\n--M--\r\n",
        subject.len(),
        base64::engine::general_purpose::STANDARD.encode(xml)
    )
    .into_bytes()
}

/// Phân tích hóa đơn điện tử XML hợp lệ và chống tấn công XXE.
#[tokio::test(flavor = "multi_thread")]
async fn a_valid_invoice_is_summarised_and_an_xxe_file_is_refused() {
    let h = Harness::new();
    let server = FakeServer::new(Flavor::Jmap, ME);
    server.deliver(mail_with_xml("Hóa đơn tháng 12", "HD_0001234.xml", INVOICE), &["Inbox"], UtcTimestamp::from_millis(T0 - HOUR_MS));
    server.deliver(mail_with_xml("Tài liệu", "data.xml", XXE), &["Inbox"], UtcTimestamp::from_millis(T0 - HOUR_MS));
    let a = h.add(ME, Flavor::Jmap.provider(), &server).await;
    h.sync(a).await;
    let inbox = h.role(a, MailboxRole::Inbox);
    let good = h.by_subject(a, inbox, "Hóa đơn tháng 12").id;
    let bad = h.by_subject(a, inbox, "Tài liệu").id;

    let QueryResult::EInvoices { invoices } = h.query(Query::EInvoices { account: a, message: good }).await else { panic!() };
    assert_eq!(invoices.len(), 1);
    assert_eq!(invoices[0].name.as_str(), "HD_0001234.xml");
    let s = invoices[0].summary.clone().unwrap();
    assert_eq!((s.number.as_str(), s.issued_on.as_str(), s.total.as_str()), ("0001234", "2026-12-08", "11000000"));
    assert_eq!((s.seller.tax_code.as_deref(), s.buyer.tax_code.as_deref()), (Some("0101234567"), Some("0309876543")));
    assert!(s.signatures.seller_signed && s.signatures.well_formed);

    let QueryResult::EInvoices { invoices } = h.query(Query::EInvoices { account: a, message: bad }).await else { panic!() };
    assert_eq!(invoices[0].summary, None);
    assert_eq!(invoices[0].error, Some(ErrorCode::InvalidInput { field: InputField::EInvoice }));

    // The table covers the readable invoices only.
    let report = Query::EInvoiceReport { account: a, messages: vec![good, bad], format: ReportFormat::Csv };
    let QueryResult::EInvoiceReport { text } = h.query(report).await else { panic!() };
    assert_eq!(text.lines().count(), 2);
    assert!(text.contains("\"C26TAA\",\"0001234\",\"2026-12-08\""), "{text}");
    let report = Query::EInvoiceReport { account: a, messages: vec![good], format: ReportFormat::Json };
    let QueryResult::EInvoiceReport { text } = h.query(report).await else { panic!() };
    let back: Vec<vietmail_core_types::EInvoiceSummary> = serde_json::from_str(&text).unwrap();
    assert_eq!(back, [s]);
}
