//! Live checks against the AI command-line tools signed in on this machine (Codex CLI, Claude
//! Code, Gemini CLI). Ignored by default: they need the tools installed and signed in, and each
//! question counts against the user's plan. Only a trivial question, or the synthetic sample
//! mails below (written for these measurements, never real mail), is ever sent.
//!
//! `cargo test -p vietmail-host --test ai_cli_live -- --ignored --nocapture --test-threads=1`
#![allow(clippy::unwrap_used, clippy::panic)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use vietmail_core_types::{
    AI_DATA_BEGIN, AI_DATA_END, AccountId, AiAudience, AiCliTool, AiComposeAssist, AiComposeMode, AiLanguage,
    AiProviderConfig, AiProviderKind, AiRewriteRequest, AiSmartReplyRequest, AiSummaryRequest, AiTone,
    AiTranslationRequest, MAX_SMART_REPLIES,
};
use vietmail_host::ai_cli::{AiCli, AiRouter, AiTask, task_message};
use vietmail_net::ai::{HttpAiProvider, prompts};
use vietmail_ports::{AiConnection, AiProvider};

const QUESTION: &str = "Trả lời đúng một từ: ok";

async fn asks(tool: AiCliTool) {
    let cli = AiCli::default();
    let status = cli.status(tool).await;
    println!(
        "{}: installed={} sign_in={:?} version={:?} outdated={}",
        tool.label(),
        status.program.is_some(),
        status.sign_in,
        status.version,
        status.outdated
    );
    let started = Instant::now();
    let result = cli.ask(tool, "", QUESTION, AiTask::Test).await;
    println!("{} answered in {:.1?}: {result:?}", tool.label(), started.elapsed());
    let answer = result.unwrap();
    assert!(answer.text.to_lowercase().contains("ok"), "{answer:?}");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Claude Code installed and signed in"]
async fn claude_code_answers() {
    asks(AiCliTool::Claude).await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Codex CLI installed and signed in"]
async fn codex_answers() {
    asks(AiCliTool::Codex).await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Gemini CLI installed and signed in"]
async fn gemini_cli_answers() {
    asks(AiCliTool::Gemini).await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Codex CLI installed and signed in"]
async fn a_model_the_account_refuses_falls_back_to_one_that_answers() {
    let cli = AiCli::default();
    let answer = cli.ask(AiCliTool::Codex, "vietmail-no-such-model", QUESTION, AiTask::Test).await;
    println!("{answer:?}");
    let answer = answer.unwrap();
    assert_ne!(answer.model, "vietmail-no-such-model");
}

// ---- mail actions through Claude Code: cold start against a process waiting ahead --------------

const TRANSLATE_IN: &str = "Hi team, quick update on the Q3 vendor review. We met with the two shortlisted suppliers \
    last week. The first one offered a lower unit price but needs a 12-month minimum commitment and cannot deliver \
    before October. The second one is about 8% more expensive, yet they can start shipping in three weeks and accept \
    monthly orders without a minimum. Given the delays we had in the spring, I lean towards the second supplier, at \
    least for the first two quarters, and we can renegotiate once volumes are clearer. Please send me your comments \
    by Thursday so I can prepare the proposal for the board meeting on Monday. If anyone has worked with either \
    supplier before, let me know what your experience was like. Thanks!";
const SUMMARY_IN: &str = "Chào anh Minh,\n\nEm gửi anh cập nhật tình hình dự án triển khai hệ thống quản lý kho cho \
    chi nhánh Đà Nẵng sau buổi họp chiều thứ Ba.\n\nThứ nhất, về tiến độ: phần cài đặt máy chủ và cấu hình mạng đã \
    hoàn tất từ tuần trước. Đội kỹ thuật đã nhập xong khoảng 70% dữ liệu tồn kho cũ; phần còn lại chủ yếu là các mã \
    hàng bị trùng giữa hai kho cũ nên cần bộ phận kế toán xác nhận trước khi nhập. Dự kiến xong vào cuối tuần sau \
    nếu kế toán phản hồi trước thứ Sáu.\n\nThứ hai, về đào tạo: chi nhánh đề nghị dời buổi đào tạo người dùng từ \
    ngày 20 sang ngày 27 vì đang vào đợt kiểm kê cuối năm. Em thấy hợp lý, nhưng như vậy ngày chạy thật sẽ lùi theo \
    khoảng một tuần, tức là đầu tháng sau thay vì cuối tháng này.\n\nThứ ba, về chi phí: nhà cung cấp máy quét mã \
    vạch báo tăng giá khoảng 5% do tỷ giá. Tổng chi phí phát sinh khoảng 18 triệu đồng, vẫn nằm trong khoản dự \
    phòng 10% của dự án, nhưng em cần anh duyệt để làm thủ tục thanh toán.\n\nThứ tư, có một rủi ro: đường truyền \
    internet ở kho phụ hay chập chờn vào giờ cao điểm. Đội kỹ thuật đề xuất lắp thêm một đường 4G dự phòng, chi \
    phí khoảng 600 nghìn mỗi tháng. Việc này chưa có trong ngân sách.\n\nTóm lại, em cần anh: (1) đồng ý dời ngày \
    đào tạo sang 27, (2) duyệt khoản phát sinh 18 triệu cho máy quét, và (3) cho ý kiến về đường 4G dự phòng. Nếu \
    được, anh phản hồi giúp em trước thứ Năm để em kịp báo chi nhánh.\n\nEm cảm ơn anh,\nLan";
const REPLY_IN: &str = "Chào chị,\n\nBên em muốn hẹn một buổi gặp ngắn (khoảng 30 phút) để giới thiệu gói dịch vụ \
    lưu trữ mới. Chị có rảnh vào sáng thứ Tư hoặc chiều thứ Năm tuần này không ạ?\n\nTrân trọng,\nHùng";

/// The mail as the engine hands it over: one message with its headers, inside the markers.
fn as_engine_sends(from: &str, subject: &str, body: &str) -> String {
    let message = format!("--- Thư 1/1 ---\nTừ: {from}\nNgày: 2026-12-18T09:00:00+07:00\nTiêu đề: {subject}\n\n{body}");
    format!("{AI_DATA_BEGIN}\n{message}\n{AI_DATA_END}")
}

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(f64::total_cmp);
    v.get(v.len() / 2).copied().unwrap_or(f64::NAN)
}

/// Five questions of each task, cold (no process waiting) then warm (one started five seconds
/// before, as while the user reads the mail), with the time to the first word and in total and
/// the tokens of the prompt VietMail builds. Then each task once through the engine's provider.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Claude Code installed and signed in; sends synthetic sample mails only"]
async fn mail_actions_cold_and_warm() {
    let owner = AccountId::new();
    let cli = Arc::new(AiCli::default());
    let max_suggestions = u8::try_from(MAX_SMART_REPLIES).unwrap();
    let translate = AiTranslationRequest {
        content: as_engine_sends("Alex <alex@example.com>", "Q3 vendor review", TRANSLATE_IN),
        target: AiLanguage::Vietnamese,
    };
    let summary = AiSummaryRequest {
        content: as_engine_sends("Lan <lan@example.com>", "Cập nhật dự án kho Đà Nẵng", SUMMARY_IN),
        language: AiLanguage::Vietnamese,
    };
    let reply = AiSmartReplyRequest {
        content: as_engine_sends("Hùng <hung@example.com>", "Hẹn gặp giới thiệu dịch vụ", REPLY_IN),
        language: AiLanguage::Vietnamese,
        max_suggestions,
    };
    let tasks = [
        ("dịch", AiTask::Translate, task_message(&prompts::translation(&translate).unwrap())),
        ("tóm tắt", AiTask::Summarize, task_message(&prompts::summary(&summary).unwrap())),
        ("gợi ý trả lời", AiTask::SmartReplies, task_message(&prompts::smart_replies(&reply).unwrap())),
    ];
    println!("| task | mode | first token (median) | total (median) | tokens in | tokens out | warm runs |");
    println!("|---|---|---|---|---|---|---|");
    for (name, task, message) in &tasks {
        for warm in [false, true] {
            let (mut firsts, mut totals, mut ins, mut outs, mut warm_runs) = (vec![], vec![], vec![], vec![], 0);
            for _ in 0..5 {
                if warm {
                    cli.keep_warm(Some((owner, "")));
                    tokio::time::sleep(Duration::from_secs(5)).await;
                } else {
                    cli.keep_warm(None);
                }
                let answer = cli.ask(AiCliTool::Claude, "", message, *task).await.unwrap();
                firsts.push(answer.first_token.unwrap_or(answer.elapsed).as_secs_f64());
                totals.push(answer.elapsed.as_secs_f64());
                ins.push(answer.usage.input_tokens.unwrap_or_default() as f64);
                outs.push(answer.usage.output_tokens.unwrap_or_default() as f64);
                warm_runs += usize::from(answer.warm);
                if !warm {
                    // The spare started after a warm answer must not serve the next cold run.
                    cli.keep_warm(None);
                }
            }
            println!(
                "| {name} | {} | {:.2} s | {:.2} s | {:.0} | {:.0} | {warm_runs}/5 |",
                if warm { "warm" } else { "cold" },
                median(firsts),
                median(totals),
                median(ins),
                median(outs)
            );
        }
    }
    cli.keep_warm(None);

    // The engine's path: the router reads each answer as the HTTP providers do.
    let http = HttpAiProvider::new(&vietmail_net::tls::TrustAnchors::Platform, vietmail_net::ai::AI_TIMEOUT).unwrap();
    let router = AiRouter::new(Arc::new(http), Arc::clone(&cli));
    let conn = AiConnection { config: AiProviderConfig::new(AiProviderKind::ClaudeCli, ""), api_key: None };
    let t = router.translate(&conn, &translate).await.unwrap();
    let s = router.summarize(&conn, &summary).await.unwrap();
    let r = router.smart_replies(&conn, &reply).await.unwrap();
    println!(
        "translation: {}\n\nsummary: {}\nitems: {:?}\n\nreplies: {:?}",
        t.text, s.summary, s.action_items, r.suggestions
    );
    assert!(!t.text.is_empty() && !s.summary.is_empty() && !s.summary.starts_with('{') && !r.suggestions.is_empty());
    assert!(!cli.has_spare());
}

/// "Viết cùng AI" as the engine asks it: the mail replied to, the draft and the selected part,
/// each in its own markers, and the request as the instruction.
fn as_engine_composes(request: &str, mode: AiComposeMode, draft: &str, selection: Option<&str>) -> AiRewriteRequest {
    let wrap = |text: &str| format!("{AI_DATA_BEGIN}\n{text}\n{AI_DATA_END}");
    let mut parts = vec![format!(
        "The email being replied to (or forwarded):\n{}",
        as_engine_sends("Hùng <hung@example.com>", "Hẹn gặp giới thiệu dịch vụ", REPLY_IN)
    )];
    if !draft.is_empty() {
        parts.push(format!("The user's draft (new text only):\n{}", wrap(draft)));
    }
    if let Some(part) = selection {
        parts.push(format!("The part of the user's draft to change:\n{}", wrap(part)));
    }
    AiRewriteRequest {
        content: parts.join("\n\n"),
        tone: AiTone::default(),
        audience: AiAudience::default(),
        language: AiLanguage::Vietnamese,
        assist: Some(AiComposeAssist { request: request.into(), mode }),
    }
}

/// The three ways "Viết cùng AI" changes a draft, cold once then warm three times, with the time
/// to the first word and in total; then one request through the engine's provider, which
/// streams under its own task, and one translation (the header block must not come back).
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Claude Code installed and signed in; sends synthetic sample mails only"]
async fn writing_with_ai_cold_and_warm() {
    let owner = AccountId::new();
    let cli = Arc::new(AiCli::default());
    let selected = "em gui truoc tai lieu gioi thieu cho chi xem nhe";
    let draft = format!("Chào em,\n\nChị đồng ý gặp chiều thứ Năm.\n{selected}\n\nCảm ơn em.");
    let cases = [
        (
            "thư trả lời mới",
            as_engine_composes("Đồng ý gặp chiều thứ Năm, hỏi mấy giờ", AiComposeMode::Write, "", None),
        ),
        (
            "viết lại trang trọng",
            as_engine_composes(
                "Viết lại trang trọng, có dấu",
                AiComposeMode::Revise,
                "ok chieu thu 5 gap nhe, may gio thi bao chi",
                None,
            ),
        ),
        (
            "sửa phần chọn",
            as_engine_composes("Viết lại lịch sự, có dấu", AiComposeMode::Selection, &draft, Some(selected)),
        ),
    ];
    println!("| case | mode | first token (median) | total (median) | tokens in | tokens out | warm runs |");
    println!("|---|---|---|---|---|---|---|");
    for (name, request) in &cases {
        let message = task_message(&prompts::rewrite(request).unwrap());
        let mut last = String::new();
        for (warm, runs) in [(false, 1), (true, 3)] {
            let (mut firsts, mut totals, mut ins, mut outs, mut warm_runs) = (vec![], vec![], vec![], vec![], 0);
            for _ in 0..runs {
                if warm {
                    cli.keep_warm(Some((owner, "")));
                    tokio::time::sleep(Duration::from_secs(5)).await;
                } else {
                    cli.keep_warm(None);
                }
                let answer = cli.ask(AiCliTool::Claude, "", &message, AiTask::Compose).await.unwrap();
                firsts.push(answer.first_token.unwrap_or(answer.elapsed).as_secs_f64());
                totals.push(answer.elapsed.as_secs_f64());
                ins.push(answer.usage.input_tokens.unwrap_or_default() as f64);
                outs.push(answer.usage.output_tokens.unwrap_or_default() as f64);
                warm_runs += usize::from(answer.warm);
                if !warm {
                    cli.keep_warm(None);
                }
                last = answer.text;
            }
            println!(
                "| {name} | {} | {:.2} s | {:.2} s | {:.0} | {:.0} | {warm_runs}/{runs} |",
                if warm { "warm" } else { "cold" },
                median(firsts),
                median(totals),
                median(ins),
                median(outs)
            );
        }
        println!("\n{name}:\n{last}\n");
        assert!(!last.trim().is_empty() && !last.contains('[') && !last.contains("**"), "{last}");
    }

    // The engine's path: streamed under the compose task, then read as the HTTP providers do.
    cli.keep_warm(Some((owner, "")));
    tokio::time::sleep(Duration::from_secs(5)).await;
    let http = HttpAiProvider::new(&vietmail_net::tls::TrustAnchors::Platform, vietmail_net::ai::AI_TIMEOUT).unwrap();
    let router = AiRouter::new(Arc::new(http), Arc::clone(&cli));
    let conn = AiConnection { config: AiProviderConfig::new(AiProviderKind::ClaudeCli, ""), api_key: None };
    let stream = cli.stream();
    let since = stream.borrow().seq;
    let asked = Instant::now();
    let written = router.rewrite(&conn, &cases[0].1).await.unwrap();
    println!("through the router ({:.2} s): {}", asked.elapsed().as_secs_f64(), written.text);
    let now = stream.borrow().clone();
    assert!(now.seq > since && now.task == AiTask::Compose && !now.text.is_empty());
    let translate = AiTranslationRequest {
        content: as_engine_sends("Alex <alex@example.com>", "Q3 vendor review", TRANSLATE_IN),
        target: AiLanguage::Vietnamese,
    };
    let t = router.translate(&conn, &translate).await.unwrap();
    println!("\ntranslation:\n{}", t.text);
    assert!(!t.text.contains("--- Thư") && !t.text.contains("Tiêu đề:"), "the header block came back");
    cli.keep_warm(None);
    assert!(!cli.has_spare());
}
