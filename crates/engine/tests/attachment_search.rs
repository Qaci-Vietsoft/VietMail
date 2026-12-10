//! email-search › Full-Text Search Inside Attachments.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

mod support;

use std::sync::Arc;

use support::{Adapters, FakeServer, Flavor, HOUR_MS, Harness, T0};
use vietmail_core_types::{MailboxRole, MessageId, UtcTimestamp};
use vietmail_engine::{Query, QueryResult};

const ME: &str = "sinhvien@uni.example";

/// A PDF whose text is in a Type0 font with a `ToUnicode` map, as Word saves Vietnamese.
fn pdf(phrase: &str) -> Vec<u8> {
    let mut glyphs: Vec<char> = phrase.chars().collect();
    glyphs.sort_unstable();
    glyphs.dedup();
    let gid = |c: char| glyphs.iter().position(|g| *g == c).unwrap() + 1;
    let mut cmap = String::from("begincmap\n1 begincodespacerange\n<0000> <FFFF>\nendcodespacerange\n");
    cmap.push_str(&format!("{} beginbfchar\n", glyphs.len()));
    for c in &glyphs {
        let hex: String = c.encode_utf16(&mut [0; 2]).iter().map(|u| format!("{u:04X}")).collect();
        cmap.push_str(&format!("<{:04X}> <{hex}>\n", gid(*c)));
    }
    cmap.push_str("endbfchar\nendcmap\n");
    let codes: String = phrase.chars().map(|c| format!("{:04X}", gid(c))).collect();
    let page = format!("BT /F1 12 Tf 72 700 Td <{codes}> Tj ET");
    let stream = |s: &str| format!("<< /Length {} >>\nstream\n{s}\nendstream", s.len());
    format!(
        "%PDF-1.7\n1 0 obj\n<< /Type /Font /Subtype /Type0 /Encoding /Identity-H /ToUnicode 2 0 R >>\nendobj\n\
2 0 obj\n{}\nendobj\n3 0 obj\n<< /Type /Page /Resources << /Font << /F1 1 0 R >> >> /Contents 4 0 R >>\nendobj\n\
4 0 obj\n{}\nendobj\ntrailer\n<< /Root 3 0 R >>\n%%EOF\n",
        stream(&cmap),
        stream(&page)
    )
    .into_bytes()
}

fn mail(subject: &str, files: &[(&str, &str, &[u8])]) -> Vec<u8> {
    use base64::Engine as _;
    let mut out = format!(
        "From: pdt@uni.example\r\nTo: {ME}\r\nSubject: {subject}\r\nMessage-ID: <{}.{}@uni>\r\nDate: Tue, 8 Dec 2026 08:00:00 +0700\r\n\
MIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"M\"\r\n\r\n--M\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nXem tệp đính kèm.\r\n",
        subject.len(),
        files.len()
    );
    for (name, kind, data) in files {
        out.push_str(&format!(
            "--M\r\nContent-Type: {kind}; name=\"{name}\"\r\nContent-Disposition: attachment; filename=\"{name}\"\r\nContent-Transfer-Encoding: base64\r\n\r\n{}\r\n",
            base64::engine::general_purpose::STANDARD.encode(data)
        ));
    }
    out.push_str("--M--\r\n");
    out.into_bytes()
}

async fn search(h: &Harness, account: vietmail_core_types::AccountId, query: &str) -> Vec<MessageId> {
    let QueryResult::Messages { messages } = h.query(Query::Search { account, query: query.into(), mailbox: None }).await else { panic!() };
    messages.into_iter().map(|m| m.id).collect()
}

fn server() -> Arc<FakeServer> {
    let server = FakeServer::new(Flavor::Jmap, ME);
    let at = UtcTimestamp::from_millis(T0 - HOUR_MS);
    let decision = pdf("Quyết định cấp học bổng học kỳ 2");
    server.deliver(mail("Thông báo của phòng đào tạo", &[("quyet_dinh.pdf", "application/pdf", &decision)]), &["Inbox"], at);
    server.deliver(mail("Lịch", &[("ghi_chu.txt", "text/plain", "Lịch thi cuối kỳ".as_bytes())]), &["Inbox"], at);
    // A damaged PDF, and a program named like a PDF that carries the same words: never read.
    let damaged: &[u8] = b"%PDF-1.7\n4 0 obj\n<< /Length 999999 /Filter /FlateDecode >>\nstream\n\xff\xfe\x00 hoc bong";
    let disguised = [b"MZ\x90\x00".as_slice(), b"(hoc bong) Tj"].concat();
    server.deliver(mail("Tệp khác", &[("hong.pdf", "application/pdf", damaged), ("tai_lieu.pdf", "application/pdf", &disguised)]), &["Inbox"], at);
    let mut mixed = mail("Thư có phần mã hóa", &[("ghichu.txt", "text/plain", b"noidung rieng")]);
    mixed.truncate(mixed.len() - b"--M--\r\n".len());
    mixed.extend_from_slice(b"--M\r\nContent-Type: multipart/encrypted; protocol=\"application/pgp-encrypted\"; boundary=\"P\"\r\n\r\n--P\r\nContent-Type: application/pgp-encrypted\r\n\r\nVersion: 1\r\n--P\r\nContent-Type: application/octet-stream\r\n\r\nciphertext\r\n--P--\r\n--M--\r\n");
    server.deliver(mixed, &["Inbox"], at);
    server
}

/// Tìm kiếm từ khóa nằm bên trong tệp PDF đính kèm.
#[tokio::test(flavor = "multi_thread")]
async fn words_inside_a_pdf_attachment_find_the_message_and_name_the_file() {
    let adapters = Adapters { attachment_text: Some(Arc::new(vietmail_attachment_text::Extractor)), ..Adapters::default() };
    let h = Harness::with_adapters(adapters);
    let server = server();
    let a = h.add(ME, Flavor::Jmap.provider(), &server).await;
    h.sync(a).await;
    let inbox = h.role(a, MailboxRole::Inbox);
    let notice = h.by_subject(a, inbox, "Thông báo của phòng đào tạo").id;
    let schedule = h.by_subject(a, inbox, "Lịch").id;
    let other = h.by_subject(a, inbox, "Tệp khác").id;
    let protected = h.by_subject(a, inbox, "Thư có phần mã hóa").id;

    assert_eq!(search(&h, a, "hoc bong").await, [notice]);
    assert_eq!(search(&h, a, "\"quyet dinh\" hoc ky").await, [notice]);
    assert_eq!(search(&h, a, "lich thi").await, [schedule]);
    assert!(search(&h, a, "noidung rieng").await.is_empty());

    let matches = |message, query: &str| Query::AttachmentMatches { account: a, message, query: query.into() };
    let QueryResult::AttachmentMatches { names } = h.query(matches(notice, "hoc bong")).await else { panic!() };
    assert_eq!(names.iter().map(|n| n.as_str()).collect::<Vec<_>>(), ["quyet_dinh.pdf"]);
    let QueryResult::AttachmentMatches { names } = h.query(matches(other, "hoc bong")).await else { panic!() };
    assert!(names.is_empty(), "the damaged and the disguised file are skipped");
    let QueryResult::AttachmentMatches { names } = h.query(matches(other, "tai lieu")).await else { panic!() };
    assert_eq!(names.iter().map(|n| n.as_str()).collect::<Vec<_>>(), ["tai_lieu.pdf"], "names still match");
    let QueryResult::AttachmentMatches { names } = h.query(matches(protected, "ghichu")).await else { panic!() };
    assert!(names.is_empty(), "no attachment matches for a message with an encrypted part");
}

/// Without the extractor only attachment names are searchable.
#[tokio::test(flavor = "multi_thread")]
async fn without_an_extractor_only_names_are_searched() {
    let h = Harness::new();
    let server = server();
    let a = h.add(ME, Flavor::Jmap.provider(), &server).await;
    h.sync(a).await;
    assert!(search(&h, a, "hoc bong").await.is_empty());
    assert_eq!(search(&h, a, "quyet_dinh").await.len(), 1);
}

#[tokio::test]
async fn oversized_attachments_are_searchable_by_name_only() {
    use vietmail_attachment_text::{Extractor, MAX_INPUT_BYTES};

    let h = Harness::with_adapters(Adapters { attachment_text: Some(Arc::new(Extractor)), ..Adapters::default() });
    let server = FakeServer::new(Flavor::Jmap, ME);
    let mut text = b"phrase from oversized document\n".to_vec();
    text.resize(MAX_INPUT_BYTES + 1, b' ');
    server.deliver(
        mail("Big attachment", &[("quyet_dinh.txt", "text/plain", &text)]),
        &["Inbox"],
        UtcTimestamp::from_millis(T0 - HOUR_MS),
    );
    let account = h.add(ME, Flavor::Jmap.provider(), &server).await;
    h.sync(account).await;
    let inbox = h.role(account, MailboxRole::Inbox);
    let message = h.by_subject(account, inbox, "Big attachment").id;
    assert_eq!(search(&h, account, "quyet dinh").await, [message]);
    assert!(search(&h, account, "phrase from oversized document").await.is_empty());
}
