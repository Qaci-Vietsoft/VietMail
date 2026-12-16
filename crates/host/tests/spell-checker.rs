//! Configures a real child process and exercises proofing via the host and engine.
#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

use std::{
    fs,
    path::Path,
    process::Command as Process,
    sync::Arc,
    time::{Duration, Instant},
};

use serde_json::json;
use vietmail_core_types::{ErrorCode, LimitKind, PlatformService, RequiredCapability};
use vietmail_engine::{Command, CommandResult, DraftContent, DraftKind, Query, QueryResult};
use vietmail_host::seed::{MemorySecrets, Seed};
use vietmail_host::{Host, HostOptions, ProcessSpellChecker, SPELL_CHECKER_FILE};
use vietmail_net::tls::TrustAnchors;
use vietmail_ports::{LOCALE_VI_VN, SpellChecker, SpellTier, TextSpan};

const FAILED: ErrorCode = ErrorCode::PlatformFailure { service: PlatformService::SpellChecker };
const MISSING: ErrorCode = ErrorCode::CapabilityMissing { capability: RequiredCapability::SpellChecker };
const LIMIT: ErrorCode = ErrorCode::LimitExceeded { limit: LimitKind::SpellCheckSize };

#[tokio::test(flavor = "multi_thread")]
async fn configured_proofing_checks_drafts_and_bounds_process_failures() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join(SPELL_CHECKER_FILE);
    let executable = dir.path().join(format!("vs-proof-vi fixture{}", std::env::consts::EXE_SUFFIX));
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/proofing-process.rs");
    let status = Process::new(std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()))
        .arg(source)
        .arg("-o")
        .arg(&executable)
        .status()
        .unwrap();
    assert!(status.success());

    let seed = Seed::open(dir.path()).unwrap();
    let (account, _) = seed.account("an@company.example").unwrap();
    drop(seed);
    let options = || HostOptions {
        data_dir: dir.path().to_owned(),
        secrets: Arc::new(MemorySecrets::default()),
        crypto: None,
        trust: TrustAnchors::Platform,
        background: false,
        spell_checker: None,
    };
    let host = Host::open(options()).await.unwrap();
    let CommandResult::Draft { draft } =
        host.engine().execute(Command::CreateDraft { account, kind: DraftKind::New }).await.unwrap()
    else {
        panic!("expected a draft");
    };
    let query = Query::SpellCheck { account, draft: draft.id };
    assert_eq!(host.engine().query(query.clone()).await, Err(MISSING));
    drop(host);
    fs::write(&config, json!({"executable": executable, "timeout_ms": 1500}).to_string()).unwrap();
    let host = Host::open(options()).await.unwrap();
    let text = "ngừoi quyêt";
    host.engine()
        .execute(Command::UpdateDraft {
            account,
            draft: draft.id,
            content: DraftContent { subject: text.into(), text: text.into(), ..DraftContent::default() },
        })
        .await
        .unwrap();
    let QueryResult::SpellCheck { subject, body } = host.engine().query(query).await.unwrap() else {
        panic!("expected diagnostics");
    };
    assert_eq!(subject, body);
    assert_eq!(
        subject.iter().map(|d| d.tier).collect::<Vec<_>>(),
        [SpellTier::Typo, SpellTier::ToneDiacritic, SpellTier::GrammarStyle]
    );
    assert_eq!(subject[0].span, TextSpan { start: 0, end: "ngừoi".len() });
    assert_eq!(subject[1].span, TextSpan { start: "ngừoi ".len(), end: text.len() });
    assert_eq!(subject[1].suggestions, ["quyết"]);

    let checker = ProcessSpellChecker::load(&config).unwrap().unwrap();
    assert_eq!(checker.check("EXIT_NONZERO", LOCALE_VI_VN), Err(FAILED));
    assert_eq!(checker.check("MALFORMED", LOCALE_VI_VN), Err(FAILED));
    assert_eq!(checker.check("OVERSIZED", LOCALE_VI_VN), Err(LIMIT));
    assert_eq!(checker.check(&"\n".repeat(200_000), LOCALE_VI_VN), Err(LIMIT), "JSON escapes count toward the cap");
    let start = Instant::now();
    assert_eq!(checker.check("STALL", LOCALE_VI_VN), Err(FAILED));
    assert!(start.elapsed() < Duration::from_secs(8), "the process must not hold up the caller");
}
