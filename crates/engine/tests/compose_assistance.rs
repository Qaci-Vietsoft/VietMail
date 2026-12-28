//! compose-automation spec, compose assistance: the forgotten-attachment reminder, the
//! built-in student templates, `vs-proof-vi` spell checking and large attachments as cloud links.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

mod support;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use support::{Adapters, DAY_MS, FakeServer, Flavor, HOUR_MS, Harness, T0, mail};
use vietmail_core_types::{
    AccountId, DraftId, EmailAddress, ErrorCode, InputField, LimitKind, MailboxRole, Protocol, RequiredCapability,
    UtcTimestamp,
};
use vietmail_engine::{
    CloudLink, Command, CommandResult, Draft, DraftAttachment, DraftContent, DraftKind, Query, QueryResult, SendSchedule,
};
use vietmail_mime_codec::{ParseLimits, parse};
use vietmail_model::SalutationPart;
use vietmail_ports::{
    CloudAttachmentUploader, CloudFile, MailStore, SharedLink, SpellChecker, SpellDiagnostic, SpellTier, TextSpan,
};

const MIB: usize = 1024 * 1024;

// ---- adapters ------------------------------------------------------------------------------

/// A `vs-proof-vi` stand-in that knows three mistakes, one per tier.
struct ThreeTierProof;

impl SpellChecker for ThreeTierProof {
    fn check(&self, text: &str, locale: &str) -> Result<Vec<SpellDiagnostic>, ErrorCode> {
        assert_eq!(locale, "vi-VN");
        let rules = [
            ("ngừoi", SpellTier::Typo, "người"),
            ("quyêt", SpellTier::ToneDiacritic, "quyết"),
            ("Thầy check giúp em", SpellTier::GrammarStyle, "Thầy xem giúp em"),
        ];
        let mut out = Vec::new();
        for (wrong, tier, fix) in rules {
            if let Some(start) = text.find(wrong) {
                out.push(SpellDiagnostic {
                    span: TextSpan { start, end: start + wrong.len() },
                    tier,
                    suggestions: vec![fix.to_owned()],
                });
            }
        }
        // A broken engine answer: outside the text, and inside a multi-byte character.
        out.push(SpellDiagnostic { span: TextSpan { start: 0, end: text.len() + 5 }, tier: SpellTier::Typo, suggestions: vec![] });
        if let Some(pos) = text.find('ừ') {
            out.push(SpellDiagnostic { span: TextSpan { start: pos + 1, end: pos + 2 }, tier: SpellTier::Typo, suggestions: vec![] });
        }
        Ok(out)
    }
}

/// The module is installed but not running.
struct ProofDown;

impl SpellChecker for ProofDown {
    fn check(&self, _: &str, _: &str) -> Result<Vec<SpellDiagnostic>, ErrorCode> {
        Err(ErrorCode::CapabilityMissing { capability: RequiredCapability::SpellChecker })
    }
}

/// Organisation storage stand-in: records every upload, answers with `scheme://` links.
struct RecordingCloud {
    scheme: &'static str,
    uploads: Mutex<Vec<(AccountId, String, String, usize)>>,
}

impl RecordingCloud {
    fn new(scheme: &'static str) -> Arc<Self> {
        Arc::new(Self { scheme, uploads: Mutex::default() })
    }
}

#[async_trait]
impl CloudAttachmentUploader for RecordingCloud {
    async fn upload(&self, account: AccountId, file: CloudFile) -> Result<SharedLink, ErrorCode> {
        let mut uploads = self.uploads.lock().unwrap();
        uploads.push((account, file.filename.clone(), file.content_type, file.data.len()));
        Ok(SharedLink {
            url: format!("{}://files.vietsoft.example/s/{}", self.scheme, uploads.len()),
            expires_at: UtcTimestamp::from_millis(T0 + 7 * DAY_MS),
        })
    }
}

// ---- helpers -------------------------------------------------------------------------------

async fn setup(h: &Harness, flavor: Flavor, address: &str, cloud_limit: Option<u64>) -> (Arc<FakeServer>, AccountId) {
    let server = FakeServer::new(flavor, address);
    server.st().caps.cloud_upload_limit = cloud_limit;
    let a = h.add(address, flavor.provider(), &server).await;
    h.sync(a).await;
    (server, a)
}

async fn create(h: &Harness, account: AccountId, kind: DraftKind) -> Draft {
    match h.exec(Command::CreateDraft { account, kind }).await {
        CommandResult::Draft { draft } => *draft,
        other => panic!("{other:?}"),
    }
}

async fn draft_with(h: &Harness, account: AccountId, content: DraftContent) -> DraftId {
    let d = create(h, account, DraftKind::New).await;
    h.exec(Command::UpdateDraft { account, draft: d.id, content }).await;
    d.id
}

fn to_teacher(subject: &str, text: &str) -> DraftContent {
    DraftContent {
        to: vec![EmailAddress::new("thay.nam@truong.edu.vn")],
        subject: subject.into(),
        text: text.into(),
        ..DraftContent::default()
    }
}

async fn attachment(h: &Harness, account: AccountId, filename: &str, size: usize) -> DraftAttachment {
    let CommandResult::Attachment { blob } = h.exec(Command::PutAttachment { account, data: vec![0x25; size] }).await
    else {
        panic!()
    };
    DraftAttachment { filename: filename.into(), content_type: "application/pdf".into(), blob }
}

fn send(account: AccountId, draft: DraftId, acknowledge_no_attachment: bool) -> Command {
    Command::Send { account, draft, schedule: SendSchedule::Now, acknowledge_no_attachment }
}

async fn draft(h: &Harness, account: AccountId, id: DraftId) -> Draft {
    match h.query(Query::Draft { account, draft: id }).await {
        QueryResult::Draft { draft: Some(d) } => d,
        other => panic!("{other:?}"),
    }
}

// ---- forgotten attachment ------------------------------------------------------------------

/// compose-automation › Cảnh báo khi nội dung nhắc tới tệp đính kèm nhưng chưa đính tệp nào.
#[tokio::test(flavor = "multi_thread")]
async fn a_mentioned_but_missing_attachment_blocks_sending_until_acknowledged_or_attached() {
    let h = Harness::new();
    let (server, a) = setup(&h, Flavor::Jmap, "sv.an@truong.edu.vn", None).await;

    let text = "Em gửi kèm báo cáo thực tập trong file đính kèm ạ";
    let id = draft_with(&h, a, to_teacher("Báo cáo thực tập", text)).await;
    let refused = h.try_exec(send(a, id, false)).await.unwrap_err();
    assert_eq!(refused, ErrorCode::PossibleMissingAttachment { matched_phrase: "gửi kèm".into() });
    assert!(draft(&h, a, id).await.outbox.is_none(), "not put into the Outbox");
    assert!(h.store.outbox(a).unwrap().is_empty());

    // The user confirms sending without a file.
    let CommandResult::Outbox { .. } = h.exec(send(a, id, true)).await else { panic!() };
    h.exec(Command::ProcessOutbox { account: a }).await;
    assert_eq!(server.st().submitted.len(), 1);

    // Or attaches the file: no question asked.
    let mut content = to_teacher("Báo cáo thực tập (bản 2)", text);
    content.attachments.push(attachment(&h, a, "bao-cao.pdf", 2048).await);
    let id = draft_with(&h, a, content).await;
    let CommandResult::Outbox { .. } = h.exec(send(a, id, false)).await else { panic!() };

    // The subject counts too, typed without accents.
    let id = draft_with(&h, a, to_teacher("Bai tap lon - file dinh kem", "Em chào thầy.")).await;
    assert_eq!(
        h.try_exec(send(a, id, false)).await.unwrap_err(),
        ErrorCode::PossibleMissingAttachment { matched_phrase: "dinh kem".into() }
    );
}

/// compose-automation › (same scenario): phrases inside the quoted reply history raise no warning.
#[tokio::test(flavor = "multi_thread")]
async fn phrases_in_the_quoted_history_do_not_raise_the_reminder() {
    let h = Harness::new();
    let server = FakeServer::new(Flavor::Imap, "sv.an@truong.edu.vn");
    server.deliver(
        mail("thay.nam@truong.edu.vn", "sv.an@truong.edu.vn", "Đề cương", "de-cuong@truong", "Các em xem file đính kèm nhé."),
        &["INBOX"],
        UtcTimestamp::from_millis(T0 - HOUR_MS),
    );
    let a = h.add("sv.an@truong.edu.vn", Flavor::Imap.provider(), &server).await;
    h.sync(a).await;
    let original = h.by_subject(a, h.role(a, MailboxRole::Inbox), "Đề cương");

    let reply = create(&h, a, DraftKind::Reply { message: original.id, all: false }).await;
    assert!(reply.content.text.contains("> Các em xem file đính kèm nhé."), "{}", reply.content.text);
    let mut content = reply.content.clone();
    content.text = format!("Dạ em cảm ơn thầy ạ.{}", reply.content.text);
    h.exec(Command::UpdateDraft { account: a, draft: reply.id, content }).await;
    let CommandResult::Outbox { .. } = h.exec(send(a, reply.id, false)).await else { panic!() };
}

// ---- student templates ---------------------------------------------------------------------

/// compose-automation › Tạo thư mới từ mẫu dựng sẵn cho sinh viên và mẫu tùy chỉnh
/// (the custom-template half: `compose_outbox::a_draft_from_a_template_copies_it_and_leaves_the_template_untouched`).
#[tokio::test(flavor = "multi_thread")]
async fn a_student_template_fills_a_new_draft_and_stays_unchanged() {
    let h = Harness::new();
    let (_server, a) = setup(&h, Flavor::Jmap, "sv.an@truong.edu.vn", None).await;

    let QueryResult::StudentTemplates { templates } = h.query(Query::StudentTemplates).await else { panic!() };
    let ids: Vec<_> = templates.iter().map(|t| t.id.as_str()).collect();
    assert_eq!(ids, ["xin-phep-nghi", "hoi-diem", "xin-xac-nhan", "nop-bai-gui-tai-lieu"]);
    let leave = &templates[0];
    assert_eq!(leave.name, "Xin phép nghỉ học");
    assert!(leave.fields.iter().any(|f| f.id == "ly_do" && f.label == "Lý do"));

    let fields: BTreeMap<String, String> = [
        ("ho_ten", "Nguyễn Văn An"),
        ("ma_sv", "20210001"),
        ("lop", "K66-CNTT"),
        ("ten_giang_vien", "Nam"),
        ("mon_hoc", "Mạng máy tính"),
        ("ngay", "12/12/2026"),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v.to_owned()))
    .collect();
    let filled = create(&h, a, DraftKind::StudentTemplate { template: "xin-phep-nghi".into(), fields }).await;
    assert_eq!(filled.content.subject, "[Mạng máy tính] Xin phép nghỉ học ngày 12/12/2026 - Nguyễn Văn An - 20210001");
    let text = &filled.content.text;
    assert!(text.starts_with("Kính gửi Thầy/Cô Nam,\r\n\r\nEm là Nguyễn Văn An, sinh viên lớp K66-CNTT"), "{text}");
    assert!(text.contains("vì lý do: [Lý do]."), "an unfilled quick-fill field shows its label");
    assert!(text.contains("Trân trọng,\r\nNguyễn Văn An"));
    let QueryResult::Salutation { missing } = h.query(Query::SalutationCheck { account: a, draft: filled.id }).await
    else {
        panic!()
    };
    assert!(missing.is_empty());

    // Editing the draft does not touch the template: the next draft starts from the original.
    let mut edited = filled.content.clone();
    edited.text = "Thầy ơi cho em nghỉ hôm nay ạ".into();
    h.exec(Command::UpdateDraft { account: a, draft: filled.id, content: edited }).await;
    let fresh = create(&h, a, DraftKind::StudentTemplate { template: "xin-phep-nghi".into(), fields: BTreeMap::new() }).await;
    assert!(fresh.content.text.starts_with("Kính gửi Thầy/Cô [Tên giảng viên],\r\n\r\nEm là [Họ và tên]"));
    let QueryResult::Salutation { missing } = h.query(Query::SalutationCheck { account: a, draft: filled.id }).await
    else {
        panic!()
    };
    assert_eq!(missing, [SalutationPart::Greeting, SalutationPart::SelfIntroduction, SalutationPart::Closing]);

    let unknown = DraftKind::StudentTemplate { template: "xin-hoc-bong".into(), fields: BTreeMap::new() };
    assert_eq!(
        h.try_exec(Command::CreateDraft { account: a, kind: unknown }).await.unwrap_err(),
        ErrorCode::InvalidInput { field: InputField::Draft }
    );
}

// ---- spell checking ------------------------------------------------------------------------

/// compose-automation › Kiểm tra chính tả tiếng Việt 3 tầng trên bản nháp đang soạn.
#[tokio::test(flavor = "multi_thread")]
async fn spell_check_reports_three_tiers_with_spans_and_suggestions() {
    let h = Harness::with_adapters(Adapters { spell_checker: Some(Arc::new(ThreeTierProof)), ..Adapters::default() });
    let (_server, a) = setup(&h, Flavor::Jmap, "sv.an@truong.edu.vn", None).await;
    let text = "Em là ngừoi viết báo cáo. Em đã quyêt định sửa. Thầy check giúp em ạ.";
    let id = draft_with(&h, a, to_teacher("Nhờ ngừoi xem", text)).await;

    let QueryResult::SpellCheck { subject, body } = h.query(Query::SpellCheck { account: a, draft: id }).await else {
        panic!()
    };
    let found: Vec<_> = body.iter().map(|d| (&text[d.span.start..d.span.end], d.tier, d.suggestions[0].as_str())).collect();
    assert_eq!(
        found,
        [
            ("ngừoi", SpellTier::Typo, "người"),
            ("quyêt", SpellTier::ToneDiacritic, "quyết"),
            ("Thầy check giúp em", SpellTier::GrammarStyle, "Thầy xem giúp em"),
        ],
        "spans outside the text or inside a character are dropped"
    );
    assert_eq!(subject.len(), 1);
    assert_eq!(&"Nhờ ngừoi xem"[subject[0].span.start..subject[0].span.end], "ngừoi");
}

/// A real word in the wrong place is reported besides what the checker found, never twice.
#[tokio::test(flavor = "multi_thread")]
async fn spell_check_adds_real_words_in_the_wrong_place() {
    let h = Harness::with_adapters(Adapters { spell_checker: Some(Arc::new(ThreeTierProof)), ..Adapters::default() });
    let (_server, a) = setup(&h, Flavor::Jmap, "sv.an@truong.edu.vn", None).await;
    let text = "Gửi bao cáo cho ngừoi quản lý. Em quyêt định sữa chữa.";
    let id = draft_with(&h, a, to_teacher("Bao cáo tuần", text)).await;
    let QueryResult::SpellCheck { subject, body } = h.query(Query::SpellCheck { account: a, draft: id }).await else {
        panic!()
    };
    let found: Vec<_> = body.iter().map(|d| (&text[d.span.start..d.span.end], d.suggestions[0].as_str())).collect();
    assert_eq!(found, [("bao cáo", "báo cáo"), ("ngừoi", "người"), ("quyêt", "quyết"), ("sữa chữa", "sửa chữa")]);
    assert_eq!(subject[0].suggestions, ["Báo cáo"]);
}

/// compose-automation › (same scenario): without the module, checking degrades and saving and
/// sending go on.
#[tokio::test(flavor = "multi_thread")]
async fn a_missing_or_stopped_spell_checker_never_blocks_saving_or_sending() {
    let missing = ErrorCode::CapabilityMissing { capability: RequiredCapability::SpellChecker };
    for adapters in [Adapters::default(), Adapters { spell_checker: Some(Arc::new(ProofDown)), ..Adapters::default() }] {
        let h = Harness::with_adapters(adapters);
        let (server, a) = setup(&h, Flavor::Jmap, "sv.an@truong.edu.vn", None).await;
        let id = draft_with(&h, a, to_teacher("Hỏi lịch thi", "Em hỏi ngừoi phụ trách ạ")).await;
        assert_eq!(h.engine.query(Query::SpellCheck { account: a, draft: id }).await.unwrap_err(), missing);
        let CommandResult::Outbox { .. } = h.exec(send(a, id, false)).await else { panic!() };
        h.exec(Command::ProcessOutbox { account: a }).await;
        assert_eq!(server.st().submitted.len(), 1);
    }
}

// ---- cloud links ---------------------------------------------------------------------------

/// compose-automation › Chuyển tệp đính kèm 45 MiB thành liên kết cloud trên tài khoản VietSoft.
#[tokio::test(flavor = "multi_thread")]
async fn a_45_mib_attachment_is_sent_as_a_cloud_link_never_inside_the_mime() {
    let cloud = RecordingCloud::new("https");
    let h = Harness::with_adapters(Adapters { cloud_uploader: Some(cloud.clone()), ..Adapters::default() });
    let (server, a) = setup(&h, Flavor::Jmap, "an@vietsoft.example", Some(500 * MIB as u64)).await;

    let mut content = to_teacher("Tài liệu dự án", "Gửi anh tài liệu dự án.");
    content.html = Some("<p>Gửi anh tài liệu dự án.</p>".into());
    content.attachments.push(attachment(&h, a, "tai_lieu_du_an.pdf", 45 * MIB).await);
    content.attachments.push(attachment(&h, a, "muc_luc.txt", 1024).await);
    let id = draft_with(&h, a, content).await;

    let CommandResult::Draft { draft } = h.exec(Command::ConvertAttachmentsToLinks { account: a, draft: id }).await else {
        panic!()
    };
    assert_eq!(
        *cloud.uploads.lock().unwrap(),
        [(a, "tai_lieu_du_an.pdf".to_owned(), "application/pdf".to_owned(), 45 * MIB)],
        "uploaded once, as the account; the small file stays attached"
    );
    let names: Vec<_> = draft.content.attachments.iter().map(|x| x.filename.as_str()).collect();
    assert_eq!(names, ["muc_luc.txt"]);
    let link = &draft.content.cloud_links[0];
    assert_eq!((link.filename.as_str(), link.size, link.url.as_str()), ("tai_lieu_du_an.pdf", 45 * MIB as u64, "https://files.vietsoft.example/s/1"));

    let CommandResult::Outbox { .. } = h.exec(send(a, id, false)).await else { panic!() };
    h.exec(Command::ProcessOutbox { account: a }).await;
    let raw = server.st().submitted[0].raw.clone();
    assert!(raw.len() < MIB, "the 45 MiB file is not in the message ({} bytes)", raw.len());
    let sent = parse(&raw, &ParseLimits::default()).unwrap();
    let expiry = "45 MiB, hết hạn 15/12/2026";
    let text = sent.text_body.unwrap();
    assert!(text.contains(&format!("- tai_lieu_du_an.pdf: https://files.vietsoft.example/s/1 ({expiry})")), "{text}");
    let html = sent.html_body.unwrap();
    assert!(html.contains("<a href=\"https://files.vietsoft.example/s/1\">tai_lieu_du_an.pdf</a>"), "{html}");
    assert!(html.contains(expiry));
    let attached: Vec<_> = sent.attachments.iter().filter_map(|x| x.filename.as_deref()).collect();
    assert_eq!(attached, ["muc_luc.txt"]);
}

/// A link the user gave has no known expiry: only its size is written. Drafts stored before the
/// expiry became optional still open.
#[tokio::test(flavor = "multi_thread")]
async fn a_link_given_by_the_user_is_sent_without_an_expiry() {
    let h = Harness::new();
    let (server, a) = setup(&h, Flavor::Gmail, "an@gmail.com", None).await;
    let link = CloudLink {
        filename: "bai_giang.mp4".into(),
        size: 45 * MIB as u64,
        url: "https://drive.google.com/file/d/abc/view?usp=sharing".into(),
        expires_at: None,
    };
    let mut content = to_teacher("Video", "Em gửi video.");
    content.cloud_links.push(link.clone());
    let id = draft_with(&h, a, content).await;
    assert_eq!(draft(&h, a, id).await.content.cloud_links, [link]);
    let CommandResult::Outbox { .. } = h.exec(send(a, id, false)).await else { panic!() };
    h.exec(Command::ProcessOutbox { account: a }).await;
    let sent = parse(&server.st().submitted[0].raw.clone(), &ParseLimits::default()).unwrap();
    let text = sent.text_body.unwrap();
    assert!(text.contains("- bai_giang.mp4: https://drive.google.com/file/d/abc/view?usp=sharing (45 MiB)"), "{text}");

    let old = r#"{"filename":"a.pdf","size":1,"url":"https://x.example/a","expires_at":1800000000000}"#;
    assert_eq!(serde_json::from_str::<CloudLink>(old).unwrap().expires_at, Some(UtcTimestamp::from_millis(1_800_000_000_000)));
}

/// compose-automation › (same scenario): no storage, a non-HTTPS link or a file over the limit
/// leave the draft as it was.
#[tokio::test(flavor = "multi_thread")]
async fn cloud_links_need_storage_an_https_link_and_a_file_within_the_limit() {
    // No storage on the account (Gmail / school IMAP), or no uploader wired in.
    let h = Harness::with_adapters(Adapters { cloud_uploader: Some(RecordingCloud::new("https")), ..Adapters::default() });
    let (_server, gmail) = setup(&h, Flavor::Gmail, "an@gmail.com", None).await;
    let mut content = to_teacher("Video", "Video bài giảng");
    content.attachments.push(attachment(&h, gmail, "bai_giang.mp4", 21 * MIB).await);
    let id = draft_with(&h, gmail, content).await;
    let missing = ErrorCode::CapabilityMissing { capability: RequiredCapability::CloudUpload };
    assert_eq!(h.try_exec(Command::ConvertAttachmentsToLinks { account: gmail, draft: id }).await.unwrap_err(), missing);
    let bare = Harness::new();
    let (_s, vs) = setup(&bare, Flavor::Jmap, "an@vietsoft.example", Some(500 * MIB as u64)).await;
    // Storage on the server but no uploader here: the account does not offer links at all.
    let QueryResult::Accounts { accounts } = bare.query(Query::Accounts).await else { panic!() };
    assert_eq!(accounts.iter().find(|v| v.record.id == vs).unwrap().record.capabilities.cloud_upload_limit, None);
    let id = draft_with(&bare, vs, DraftContent::default()).await;
    assert_eq!(bare.try_exec(Command::ConvertAttachmentsToLinks { account: vs, draft: id }).await.unwrap_err(), missing);

    // A plain-HTTP link is never written into a message.
    let cloud = RecordingCloud::new("http");
    let h = Harness::with_adapters(Adapters { cloud_uploader: Some(cloud.clone()), ..Adapters::default() });
    let (_server, a) = setup(&h, Flavor::Jmap, "an@vietsoft.example", Some(30 * MIB as u64)).await;
    let QueryResult::Accounts { accounts } = h.query(Query::Accounts).await else { panic!() };
    assert_eq!(accounts.iter().find(|v| v.record.id == a).unwrap().record.capabilities.cloud_upload_limit, Some(30 * MIB as u64));
    let mut content = to_teacher("Tài liệu", "Tài liệu");
    content.attachments.push(attachment(&h, a, "tai_lieu.pdf", 25 * MIB).await);
    let id = draft_with(&h, a, content).await;
    let before = draft(&h, a, id).await;
    assert_eq!(
        h.try_exec(Command::ConvertAttachmentsToLinks { account: a, draft: id }).await.unwrap_err(),
        ErrorCode::ProtocolViolation { protocol: Protocol::Http }
    );
    assert_eq!(draft(&h, a, id).await.content, before.content);

    // Over the account's limit: refused before any upload.
    let mut content = to_teacher("Lớn", "Tệp lớn");
    content.attachments.push(attachment(&h, a, "lon.iso", 31 * MIB).await);
    let id = draft_with(&h, a, content).await;
    assert_eq!(
        h.try_exec(Command::ConvertAttachmentsToLinks { account: a, draft: id }).await.unwrap_err(),
        ErrorCode::LimitExceeded { limit: LimitKind::AttachmentSize }
    );
    assert_eq!(cloud.uploads.lock().unwrap().len(), 1, "only the HTTP attempt above");

    // Under the 20 MiB threshold in all: nothing to convert.
    let mut content = to_teacher("Nhỏ", "Tệp nhỏ");
    content.attachments.push(attachment(&h, a, "a.pdf", 12 * MIB).await);
    content.attachments.push(attachment(&h, a, "b.pdf", 8 * MIB).await);
    let id = draft_with(&h, a, content).await;
    let CommandResult::Draft { draft } = h.exec(Command::ConvertAttachmentsToLinks { account: a, draft: id }).await else {
        panic!()
    };
    assert_eq!(draft.content.attachments.len(), 2);
    assert!(draft.content.cloud_links.is_empty());
}
