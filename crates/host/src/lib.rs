//! `vietmail-host` (layer L5): the composition root shared by `vietmail-cli` and `vietmail-mcp`.
//!
//! It opens the data directory (the append-only store), builds the engine on the ports, and
//! connects every configured account to its server:
//! - where each account's server lives is kept in `servers.json` beside the store (host, port,
//!   TLS mode, user name; never a secret);
//! - passwords and OAuth sessions live in the OS secret store under the account's id;
//! - JMAP accounts get a [`JmapBackend`], the others an [`ImapSmtpBackend`] whose mailbox names
//!   are resolved through the store.
//!
//! - the VietSoft Suite executables are named in `suite-apps.json` ([`ProcessSuiteLauncher`]);
//!   attachments opened in them are first copied with Mark-of-the-Web into
//!   [`OPEN_ATTACHMENTS_DIR`] (Windows).
//!
//! - an AI command-line tool the user signed in to on this machine (Codex, Claude Code, Gemini
//!   CLI) is run as a child process by [`ai_cli`]; VietMail never handles its sign-in.
//!
//! Shared mailboxes are not listed here: the engine mounts them under their parent account.
#![forbid(unsafe_code)]

pub mod ai_cli;
mod calendar_bridge;
pub mod feco;
mod launcher_apps;
mod oauth;
mod servers;
mod spell_checker;
mod suite_apps;
#[cfg(feature = "seed")]
pub mod seed;

use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use vietmail_core_types::{AccountId, AccountRecord, EmailAddress, ErrorCode, InputField, MailboxId, ProviderKind};
use vietmail_engine::{Command, CryptoDeps, EngineConfig, EngineDeps, EngineFacade};
use vietmail_net::ai::{AI_TIMEOUT, HttpAiProvider};
use vietmail_net::auth::Credentials;
use vietmail_net::http::HttpClient;
use vietmail_net::imap_backend::{ImapConfig, ImapSmtpBackend, MailboxDirectory};
use vietmail_net::jmap_backend::{JmapBackend, JmapConfig};
use vietmail_net::tls::{TrustAnchors, client_config};
use vietmail_core_types::ServerMailboxRef;
use vietmail_ports::{Clock, MailBackend, MailStore, SecretKey, SecretKind, SecretStore, SecretString, SystemClock};
use zeroize::Zeroizing;
use vietmail_storage::FileMailStore;

pub use oauth::{
    GOOGLE_CLIENT_ID_VAR, GOOGLE_CLIENT_SECRET_VAR, GOOGLE_OAUTH_FILE, GmailServers, GoogleOAuthConfig,
    NewOAuthAccount, OAuthAttempt, import_google_oauth_file,
};
pub use calendar_bridge::{CALENDAR_BRIDGE_FILE, CalendarBridgeConfig, CalendarTarget, FileCalendarBridge};
pub use spell_checker::{ProcessSpellChecker, SPELL_CHECKER_FILE};
pub use servers::{EndpointConfig, OAuthConfig, ServerConfig, TlsMode};
use servers::StoredServer;
pub use suite_apps::{ProcessSuiteLauncher, SUITE_APPS_FILE};

/// File (beside the store) holding where each account's server lives.
pub const SERVERS_FILE: &str = "servers.json";
/// Folder (inside the data directory) where attachments are copied before a Suite application
/// opens them.
pub const OPEN_ATTACHMENTS_DIR: &str = "open-attachments";
/// Connect and read timeout of every server connection.
pub const NETWORK_TIMEOUT: Duration = Duration::from_secs(30);

/// What the host is built from.
pub struct HostOptions {
    pub data_dir: PathBuf,
    pub secrets: Arc<dyn SecretStore>,
    /// S/MIME and OpenPGP key services; `None`: secure mail is refused.
    pub crypto: Option<CryptoDeps>,
    pub trust: TrustAnchors,
    /// Run sync, push and the outbox in the background (a long-lived process); off for one-shot
    /// commands, which act only when told.
    pub background: bool,
    /// The spell checker used when no `vs-proof-vi` is configured ([`SPELL_CHECKER_FILE`]);
    /// `None`: spell checking needs `vs-proof-vi`.
    pub spell_checker: Option<Arc<dyn vietmail_ports::SpellChecker>>,
}

impl HostOptions {
    /// The Windows set-up: Credential Manager, CNG / CryptoAPI and `gpg-agent` when Gpg4win runs,
    /// the OS certificate store for TLS.
    #[cfg(windows)]
    #[must_use]
    pub fn windows(data_dir: PathBuf, background: bool) -> Self {
        use vietmail_platform_win::{cng::WindowsCertStore, credential_manager::CredentialManager, gpg_agent::GpgAgent};
        let certs = Arc::new(WindowsCertStore::with_trust_anchors_dir(data_dir.join("trust-anchors")));
        let crypto = Some(CryptoDeps {
            smime: Some(vietmail_engine::SmimeDeps {
                smime_keys: Arc::clone(&certs) as _,
                chain: certs,
                revocation: vietmail_ports::RevocationMode::Online,
            }),
            pgp: GpgAgent::discover().map(|agent| Arc::new(agent) as _),
        });
        Self {
            data_dir,
            secrets: Arc::new(CredentialManager::default()),
            crypto,
            trust: TrustAnchors::Platform,
            background,
            spell_checker: Some(Arc::new(vietmail_platform_win::spell::WindowsSpellChecker)),
        }
    }

    /// The macOS set-up: the login Keychain for secrets and S/MIME, `gpg-agent` when GnuPG is
    /// there, the OS trust store for TLS.
    #[cfg(target_os = "macos")]
    #[must_use]
    pub fn macos(data_dir: PathBuf, background: bool) -> Self {
        use vietmail_platform_win::{cert_store::KeychainCertStore, gpg_agent::GpgAgent};
        let certs = Arc::new(KeychainCertStore::with_trust_anchors_dir(data_dir.join("trust-anchors")));
        let crypto = Some(CryptoDeps {
            smime: Some(vietmail_engine::SmimeDeps {
                smime_keys: Arc::clone(&certs) as _,
                chain: certs,
                revocation: vietmail_ports::RevocationMode::Online,
            }),
            pgp: GpgAgent::discover().map(|agent| Arc::new(agent) as _),
        });
        Self {
            data_dir,
            secrets: Arc::new(vietmail_platform_win::keychain::Keychain::default()),
            crypto,
            trust: TrustAnchors::Platform,
            background,
            spell_checker: Some(Arc::new(vietmail_platform_win::spell::MacSpellChecker)),
        }
    }

    /// The Linux set-up: the desktop's keyring for secrets, `gpg-agent` when GnuPG is there, the
    /// distribution's certificates for TLS. S/MIME and spelling have no adapter there.
    #[cfg(target_os = "linux")]
    #[must_use]
    pub fn linux(data_dir: PathBuf, background: bool) -> Self {
        let pgp = vietmail_platform_win::gpg_agent::GpgAgent::discover().map(|agent| Arc::new(agent) as _);
        Self {
            data_dir,
            secrets: Arc::new(vietmail_platform_win::keyring::Keyring::default()),
            crypto: Some(CryptoDeps { smime: None, pgp }),
            trust: TrustAnchors::Platform,
            background,
            spell_checker: None,
        }
    }
}

/// An account to add.
pub struct NewAccount {
    pub address: EmailAddress,
    pub provider: ProviderKind,
    pub server: ServerConfig,
    pub password: SecretString,
}

/// The running engine with its accounts connected.
pub struct Host {
    engine: EngineFacade,
    ai: Arc<HttpAiProvider>,
    ai_cli: Arc<ai_cli::AiCli>,
    calendar: Option<Arc<calendar_bridge::CalendarIntegration>>,
    store: Arc<FileMailStore>,
    secrets: Arc<dyn SecretStore>,
    clock: Arc<dyn Clock>,
    trust: TrustAnchors,
    data_dir: PathBuf,
    /// Accounts that could not be connected at start-up, and why (they stay usable offline).
    attach_errors: Vec<(AccountId, ErrorCode)>,
    /// The launcher sign-in, set once: at open ([`Host::open`]) or by [`Host::connect_feco`].
    feco_session: tokio::sync::OnceCell<Result<Option<feco::FecoSession>, feco::FecoError>>,
    account_changes: tokio::sync::Mutex<()>,
    oauth_vault_changes: Arc<std::sync::Mutex<()>>,
}

impl Host {
    /// Opens the data directory, connects every configured account and, when V-Launcher started
    /// the process, exchanges its launch code for a V-Eco session (up to the launcher timeout).
    ///
    /// # Errors
    /// Storage errors (another process holds the store) or unreadable adapter or server configuration.
    pub async fn open(options: HostOptions) -> Result<Self, ErrorCode> {
        let host = Self::open_without_feco(options).await?;
        host.connect_feco().await;
        Ok(host)
    }

    /// Like [`Host::open`] but without the network: the mailbox is usable at once and the
    /// launcher sign-in waits for [`Host::connect_feco`] (until then [`Host::feco_status`] is
    /// [`feco::FecoSessionStatus::Pending`]).
    ///
    /// # Errors
    /// Storage errors (another process holds the store) or unreadable adapter or server configuration.
    pub async fn open_without_feco(options: HostOptions) -> Result<Self, ErrorCode> {
        let ai = HttpAiProvider::new(&options.trust, AI_TIMEOUT)?;
        Self::open_with_provider(options, Arc::new(ai)).await
    }

    /// Desktop permits only the built-in cloud services. Launcher sign-in stays deferred.
    ///
    /// # Errors
    /// Storage errors or unreadable adapter or server configuration.
    pub async fn open_preview(options: HostOptions) -> Result<Self, ErrorCode> {
        let http = HttpClient::new(&options.trust, NETWORK_TIMEOUT)?;
        let gemini = (|| {
            vietmail_net::ai::GeminiClient::new(
                http,
                &std::env::var("VIETMAIL_GEMINI_CLIENT_ID").ok()?,
                &std::env::var("VIETMAIL_GEMINI_CLIENT_SECRET").ok()?,
                std::env::var("VIETMAIL_GEMINI_PROJECT").ok()?,
            )
        })();
        let ai = HttpAiProvider::new(&options.trust, AI_TIMEOUT)?.desktop(gemini);
        Self::open_with_provider(options, Arc::new(ai)).await
    }

    async fn open_with_provider(
        options: HostOptions,
        ai: Arc<HttpAiProvider>,
    ) -> Result<Self, ErrorCode> {
        let HostOptions { data_dir, secrets, crypto, trust, background, spell_checker: fallback_spell } = options;
        let store = Arc::new(FileMailStore::open(&data_dir)?);
        let clock: Arc<dyn Clock> = Arc::new(SystemClock::new());
        // One-click unsubscribe (RFC 8058) is an HTTPS POST through the same TLS trust.
        let unsubscribe = Arc::new(HttpClient::new(&trust, NETWORK_TIMEOUT)?);
        let suite_launcher = Arc::new(ProcessSuiteLauncher::for_data_dir(&data_dir)?);
        let calendar = calendar_bridge::CalendarIntegration::load(&data_dir, &trust)?;
        let calendar_bridge = calendar.clone().map(|bridge| bridge as Arc<dyn vietmail_ports::CalendarBridge>);
        // `vs-proof-vi` when configured, else the platform's checker (Windows, macOS: its vi dictionary).
        let spell_checker = ProcessSpellChecker::load(&data_dir.join(SPELL_CHECKER_FILE))?
            .map(|checker| Arc::new(checker) as Arc<dyn vietmail_ports::SpellChecker>)
            .or(fallback_spell);
        let open_dir = data_dir.join(OPEN_ATTACHMENTS_DIR);
        std::fs::create_dir_all(&open_dir)?;
        let attachment_writer: Option<Arc<dyn vietmail_ports::AttachmentFileWriter>> =
            Some(Arc::new(vietmail_platform_win::motw::MotwFileWriter));
        #[cfg(windows)]
        let speech: Option<Arc<dyn vietmail_ports::SpeechEngine>> =
            Some(Arc::new(vietmail_platform_win::speech::WindowsSpeech::default()));
        #[cfg(target_os = "macos")]
        let speech: Option<Arc<dyn vietmail_ports::SpeechEngine>> =
            Some(Arc::new(vietmail_platform_win::speech::MacSpeech::default()));
        #[cfg(target_os = "linux")]
        let speech = None;
        #[cfg(windows)]
        let notifier = background.then(|| {
            use vietmail_platform_win::notifier::ToastNotifier;
            let render = Arc::new(render_notification);
            Arc::new(ToastNotifier::new(vietmail_platform_win::notifier::APP_ID, render)) as Arc<dyn vietmail_ports::Notifier>
        });
        let print_service = background.then(|| {
            Arc::new(vietmail_platform_win::print::PagePrintService::default()) as Arc<dyn vietmail_ports::PrintService>
        });
        #[cfg(target_os = "macos")]
        let notifier = background.then(|| {
            let render = Arc::new(render_notification);
            Arc::new(vietmail_platform_win::notifier::CenterNotifier::new(render)) as Arc<dyn vietmail_ports::Notifier>
        });
        #[cfg(target_os = "linux")]
        let notifier = background.then(|| {
            let render = Arc::new(render_notification);
            Arc::new(vietmail_platform_win::notifier::DesktopNotifier::new(render)) as Arc<dyn vietmail_ports::Notifier>
        });
        let ai_cli = Arc::new(ai_cli::AiCli::default());
        let router = Arc::new(ai_cli::AiRouter::new(Arc::clone(&ai), Arc::clone(&ai_cli)));
        let engine = EngineFacade::new(
            EngineDeps {
                store: Arc::clone(&store) as Arc<dyn MailStore>,
                secrets: Arc::clone(&secrets),
                clock: Arc::clone(&clock),
                notifier,
                crypto,
                unsubscribe: Some(unsubscribe),
                spell_checker,
                cloud_uploader: None,
                print_service,
                calendar_bridge,
                suite_launcher: Some(suite_launcher),
                attachment_writer,
                attachment_text: Some(Arc::new(vietmail_attachment_text::Extractor)),
                ai: Some(router),
                speech,
            },
            EngineConfig { background, attachment_open_dir: Some(open_dir), ..EngineConfig::default() },
        )?;
        engine.start().await?;
        let mut host = Self {
            engine, ai, calendar, store, secrets, clock, trust, data_dir, attach_errors: Vec::new(),
            ai_cli,
            feco_session: tokio::sync::OnceCell::new(),
            account_changes: tokio::sync::Mutex::new(()),
            oauth_vault_changes: Arc::default(),
        };
        let servers = servers::load(&host.servers_path())?;
        for record in host.store.accounts()? {
            let Some(server) = servers.get(&record.id) else { continue };
            let attached = match host.backend(&record, server) {
                Ok(backend) => host.engine.attach_account(record.clone(), backend).await.map(|_| ()),
                Err(e) => Err(e),
            };
            if let Err(e) = attached {
                host.attach_errors.push((record.id, e));
            }
        }
        Ok(host)
    }

    #[must_use]
    pub const fn engine(&self) -> &EngineFacade {
        &self.engine
    }

    /// The AI command-line tools on this machine and whether each is signed in.
    pub async fn ai_cli_status(&self) -> Vec<ai_cli::ToolStatus> {
        self.ai_cli.status_all().await
    }

    /// The AI answer arriving right now, word by word ([`ai_cli::AiCli::stream`]).
    #[must_use]
    pub fn ai_stream(&self) -> tokio::sync::watch::Receiver<ai_cli::AiStream> {
        self.ai_cli.stream()
    }

    /// Keeps a Claude Code process started for `account`'s `model` for the next question, or
    /// (`None`) ends it ([`ai_cli::AiCli::keep_warm`]).
    pub async fn ai_cli_keep_warm(&self, want: Option<(AccountId, String)>) {
        self.ai_cli.keep_warm(want.as_ref().map(|(account, model)| (*account, model.as_str())));
    }

    /// Ends the spare Claude Code process, if any: called when the app closes.
    pub fn ai_cli_shutdown(&self) {
        self.ai_cli.shutdown();
    }

    /// Asks `tool` one question the user typed. When another model than `model` answered and
    /// `account` uses this tool, the account keeps that model from now on.
    ///
    /// # Errors
    /// [`ai_cli::AiCliError`]; dropping the future stops the tool and its process tree.
    pub async fn ask_ai_cli(
        &self,
        account: AccountId,
        tool: vietmail_core_types::AiCliTool,
        model: &str,
        prompt: &str,
    ) -> Result<ai_cli::AiCliAnswer, ai_cli::AiCliError> {
        let mut answer = self.ai_cli.ask(tool, model, prompt, ai_cli::AiTask::Test).await?;
        if answer.model != model.trim() {
            answer.saved = self.keep_ai_cli_model(account, tool, &answer.model).await;
        }
        Ok(answer)
    }

    /// Saves `model` as the account's model when the account uses `tool` with another one.
    async fn keep_ai_cli_model(
        &self,
        account: AccountId,
        tool: vietmail_core_types::AiCliTool,
        model: &str,
    ) -> Option<Result<(), ErrorCode>> {
        use vietmail_engine::{Query, QueryResult};
        let config = match self.engine.query(Query::AiSettings { account }).await {
            Ok(QueryResult::AiSettings { config: Some(c), .. }) if c.kind == tool.kind() && c.model != model => c,
            Ok(_) => return None,
            Err(e) => return Some(Err(e)),
        };
        let config = vietmail_core_types::AiProviderConfig { model: model.to_owned(), ..config };
        Some(self.engine.execute(Command::ConfigureAi { account, config, api_key: None }).await.map(|_| ()))
    }

    /// Seeds into this host's own store (the desktop's "Xem thử" sample mailbox, chosen after the
    /// window opened). A seeded account has no server entry: it is listed at once and stays
    /// offline.
    #[cfg(feature = "seed")]
    #[must_use]
    pub fn seed(&self) -> seed::Seed {
        seed::Seed::shared(Arc::clone(&self.store))
    }

    /// Opens the linked event or the VietCalendar application when an event ID is unavailable.
    /// `Some`: only the installed application was started, which knows nothing of the event (no
    /// bridge is configured, or its link did not open); the event is in this `.ics` file, in the
    /// user's downloads, for VietCalendar to import.
    ///
    /// # Errors
    /// Without an installed VietCalendar: the bridge is unconfigured, stored links cannot be
    /// read, or the application could not be launched.
    pub fn open_in_vietcalendar(&self, account: AccountId, event: &vietmail_core_types::CalendarEvent) -> Result<Option<PathBuf>, ErrorCode> {
        let linked = match &self.calendar {
            Some(calendar) => calendar.open(account, event),
            None => Err(ErrorCode::CapabilityMissing {
                capability: vietmail_core_types::RequiredCapability::CalendarBridge,
            }),
        };
        let Err(error) = linked else { return Ok(None) };
        let launcher = launcher_apps::LauncherApps::for_data_dir(&self.data_dir);
        let programs = std::env::var_os("LOCALAPPDATA").map(|dir| PathBuf::from(dir).join("Programs"));
        let program =
            launcher_apps::LauncherApps::vietcalendar(launcher.as_ref(), programs.as_deref()).ok_or(error)?;
        #[cfg(windows)]
        let downloads = vietmail_platform_win::folders::downloads();
        #[cfg(not(windows))]
        let downloads = std::env::home_dir().map(|home| home.join("Downloads")).filter(|dir| dir.is_dir());
        let file = calendar_bridge::save_event(&downloads.unwrap_or_else(|| self.data_dir.clone()), event)?;
        launcher_apps::start(launcher.as_ref(), &program, None).map_err(|_| calendar_bridge::launch_failed())?;
        Ok(Some(file))
    }

    /// Accounts left unconnected at start-up.
    #[must_use]
    pub fn attach_errors(&self) -> &[(AccountId, ErrorCode)] {
        &self.attach_errors
    }

    /// Launcher identity or the reason an active launcher sign-in could not complete; `Ok(None)`
    /// for a standalone launch and while the sign-in is still pending.
    pub fn feco_session(&self) -> Result<Option<&feco::FecoSession>, &feco::FecoError> {
        self.feco_session.get().map_or(Ok(None), |result| result.as_ref().map(Option::as_ref))
    }

    /// Where the launcher sign-in stands.
    #[must_use]
    pub fn feco_status(&self) -> feco::FecoSessionStatus {
        self.feco_session.get().map_or(feco::FecoSessionStatus::Pending, feco::FecoSessionStatus::of)
    }

    /// Exchanges the process's launch code (`FECO_LAUNCH_CODE` and the other launcher variables)
    /// for a V-Eco session. The code is single-use: the exchange runs once, concurrent and later
    /// calls wait for and return its outcome.
    pub async fn connect_feco(&self) -> feco::FecoSessionStatus {
        self.connect_feco_with(|key| std::env::var_os(key)).await
    }

    /// [`Host::connect_feco`] with the launcher variables read through `read` (embedders, tests).
    pub async fn connect_feco_with(&self, read: impl Fn(&str) -> Option<OsString>) -> feco::FecoSessionStatus {
        let result = self.feco_session.get_or_init(|| feco::session_from_vars(read, &self.trust)).await;
        feco::FecoSessionStatus::of(result)
    }

    /// Saves the server and the password, then connects: on any failure nothing is kept.
    ///
    /// # Errors
    /// The server's answer (`auth_required`, TLS, …) or storage errors.
    pub async fn add_account(&self, new: NewAccount) -> Result<AccountRecord, ErrorCode> {
        let NewAccount { address, provider, server, password } = new;
        server.validate(provider)?;
        let record = AccountRecord::new(address, provider);
        let key = SecretKey { account: record.id, kind: SecretKind::Password };
        let _changes = self.account_changes.lock().await;
        self.secrets.put(&key, password.as_bytes())?;
        self.attach_new(record, StoredServer { server, oauth: None }).await
    }

    async fn attach_new(&self, record: AccountRecord, server: StoredServer) -> Result<AccountRecord, ErrorCode> {
        let added = async {
            let backend = self.backend(&record, &server)?;
            servers::update(&self.servers_path(), |all| {
                all.insert(record.id, server);
            })?;
            self.engine.attach_account(record.clone(), backend).await
        }
        .await;
        if added.is_err() {
            // Best effort: the original error is what the user needs to see.
            let _ = self.forget_account_secrets(record.id);
            let _ = servers::update(&self.servers_path(), |all| {
                all.remove(&record.id);
            });
        }
        added
    }

    /// Replaces the app password of a password account once the server has accepted it, then
    /// reconnects with it. The account keeps its id, mail, drafts and outbox; when the server
    /// refuses the new password or cannot be reached, the stored password stays as it was.
    ///
    /// # Errors
    /// `invalid_input { account }` for an unknown or OAuth account, the server's refusal
    /// (`auth_required`, network errors) or storage errors.
    pub async fn update_password(&self, account: AccountId, password: SecretString) -> Result<(), ErrorCode> {
        let unknown = || ErrorCode::InvalidInput { field: InputField::Account };
        let _changes = self.account_changes.lock().await;
        let record = self.store.accounts()?.into_iter().find(|a| a.id == account).ok_or_else(unknown)?;
        let server = servers::load(&self.servers_path())?.remove(&account).ok_or_else(unknown)?;
        if server.oauth.is_some() {
            return Err(unknown());
        }
        let user = server.server.user().to_owned();
        let credentials = Credentials::Password { user, password: password.clone() };
        let backend = self.backend_with(&record, &server, credentials)?;
        backend.capabilities().await?;
        let key = SecretKey { account, kind: SecretKind::Password };
        self.secrets.put(&key, password.as_bytes())?;
        self.engine.attach_account(record, backend).await.map(|_| ())
    }

    /// Forgets an account: its secrets and server entry always, its mail when `purge_local_data`.
    ///
    /// # Errors
    /// The engine's error.
    pub async fn remove_account(&self, account: AccountId, purge_local_data: bool) -> Result<(), ErrorCode> {
        let _changes = self.account_changes.lock().await;
        self.engine.execute(Command::RemoveAccount { account, purge_local_data }).await?;
        self.forget_account_secrets(account)?;
        servers::update(&self.servers_path(), |all| {
            all.remove(&account);
        })
    }

    /// The configured server of every account.
    ///
    /// # Errors
    /// An unreadable `servers.json`.
    pub fn servers(&self) -> Result<std::collections::BTreeMap<AccountId, ServerConfig>, ErrorCode> {
        Ok(servers::load(&self.servers_path())?.into_iter().map(|(id, config)| (id, config.server)).collect())
    }

    /// Public OAuth configuration for each OAuth account, without credentials.
    ///
    /// # Errors
    /// An unreadable `servers.json`.
    pub fn oauth_configs(&self) -> Result<std::collections::BTreeMap<AccountId, OAuthConfig>, ErrorCode> {
        Ok(servers::load(&self.servers_path())?.into_iter().filter_map(|(id, config)| config.oauth.map(|oauth| (id, oauth))).collect())
    }

    fn servers_path(&self) -> PathBuf {
        self.data_dir.join(SERVERS_FILE)
    }

    fn backend(&self, record: &AccountRecord, server: &StoredServer) -> Result<Arc<dyn MailBackend>, ErrorCode> {
        let user = server.server.user().to_owned();
        let credentials = if let Some(config) = &server.oauth {
            self.oauth_credentials(record.id, user, config)?
        } else {
            let key = SecretKey { account: record.id, kind: SecretKind::Password };
            let missing = || ErrorCode::AuthRequired { account: record.id };
            let stored = self.secrets.get(&key)?.ok_or_else(missing)?;
            let password = Zeroizing::new(std::str::from_utf8(&stored).map_err(|_| missing())?.to_owned());
            Credentials::Password { user, password }
        };
        self.backend_with(record, server, credentials)
    }

    fn backend_with(
        &self,
        record: &AccountRecord,
        server: &StoredServer,
        credentials: Credentials,
    ) -> Result<Arc<dyn MailBackend>, ErrorCode> {
        Ok(match &server.server {
            ServerConfig::Jmap { session_url, .. } => Arc::new(JmapBackend::new(JmapConfig {
                account: record.id,
                session_url: session_url.clone(),
                credentials,
                http: HttpClient::new(&self.trust, NETWORK_TIMEOUT)?,
                clock: Arc::clone(&self.clock),
                jmap_account: None,
            })),
            ServerConfig::Imap { imap, smtp, managesieve, .. } => Arc::new(ImapSmtpBackend::new(ImapConfig {
                account: record.id,
                provider: record.provider,
                address: record.address.clone(),
                imap: imap.endpoint(),
                smtp: smtp.endpoint(),
                managesieve: managesieve.as_ref().map(EndpointConfig::endpoint),
                credentials,
                tls: client_config(&self.trust, &[])?,
                timeout: NETWORK_TIMEOUT,
                mailboxes: Arc::new(StoreDirectory { store: Arc::clone(&self.store), account: record.id }),
                clock: Arc::clone(&self.clock),
                shared_root: None,
            })),
        })
    }
}

/// IMAP mailbox names ↔ local ids, as the store knows them.
struct StoreDirectory {
    store: Arc<FileMailStore>,
    account: AccountId,
}

impl StoreDirectory {
    /// The account's mailboxes and those of its mounted shared trees (IMAP NAMESPACE): one
    /// server, so a mailbox name is unique across them.
    fn all_mailboxes(&self) -> Vec<vietmail_ports::MailboxRecord> {
        let mut accounts = vec![self.account];
        if let Ok(all) = self.store.accounts() {
            accounts.extend(all.into_iter().filter(|a| a.shared.as_ref().is_some_and(|s| s.parent == self.account)).map(|a| a.id));
        }
        accounts.into_iter().filter_map(|a| self.store.mailboxes(a).ok()).flatten().collect()
    }
}

impl MailboxDirectory for StoreDirectory {
    fn name_of(&self, id: MailboxId) -> Option<String> {
        let mailbox = self.all_mailboxes().into_iter().find(|m| m.id == id)?;
        imap_name(mailbox.server.as_ref()?).map(str::to_owned)
    }

    fn id_of(&self, name: &str) -> Option<MailboxId> {
        self.all_mailboxes().into_iter().find(|m| m.server.as_ref().and_then(imap_name) == Some(name)).map(|m| m.id)
    }
}

fn imap_name(server: &ServerMailboxRef) -> Option<&str> {
    match server {
        ServerMailboxRef::Imap { name, .. } => Some(name),
        ServerMailboxRef::Jmap { .. } => None,
    }
}

/// The launcher-provided directory, or for a standalone launch `%LOCALAPPDATA%\VietMail`
/// (macOS: `~/Library/Application Support/VietMail`; Linux: `~/.local/share/VietMail`, or under
/// `XDG_DATA_HOME`).
#[must_use]
pub fn default_data_dir() -> PathBuf {
    resolve_data_dir(std::env::var_os("FECO_APP_DATA_DIR"), user_data_dir())
}

/// The folder where this system keeps the user's application data.
#[must_use]
pub fn user_data_dir() -> Option<OsString> {
    let in_home = |dir: &str| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(dir).into_os_string());
    if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA")
    } else if cfg!(target_os = "macos") {
        in_home("Library/Application Support")
    } else {
        // The XDG specification has a relative path ignored.
        std::env::var_os("XDG_DATA_HOME").filter(|dir| std::path::Path::new(dir).is_absolute()).or_else(|| in_home(".local/share"))
    }
}

fn resolve_data_dir(feco_dir: Option<OsString>, local_app_data: Option<OsString>) -> PathBuf {
    if let Some(dir) = feco_dir.filter(|dir| !dir.is_empty()) {
        return dir.into();
    }
    local_app_data.map_or_else(|| PathBuf::from("VietMail"), |dir| PathBuf::from(dir).join("VietMail"))
}

fn render_notification(notice: &vietmail_ports::Notification) -> (String, String) {
    use vietmail_ports::NotificationKind;
    let body = match &notice.kind {
        NotificationKind::NewMail { count, address, sender, subject, .. } => {
            let account = address.as_ref().map_or_else(String::new, |a| format!(" · {a}"));
            if *count == 1 {
                let from = sender.as_deref().filter(|s| !s.is_empty()).unwrap_or("Không rõ người gửi");
                let title = subject.as_deref().filter(|s| !s.is_empty()).unwrap_or("(Không có tiêu đề)");
                return (format!("{from}{account}"), title.to_owned());
            }
            return (format!("VietMail{account}"), format!("Bạn có {count} thư mới."));
        }
        NotificationKind::AuthRequired => "Hãy đăng nhập lại để đồng bộ thư.".to_owned(),
        NotificationKind::OutboxNeedsReview => "Có thư trong Hộp thư đi cần bạn xem lại.".to_owned(),
        NotificationKind::ScheduledSentLate { subject, scheduled_for } => {
            // Vietnam time (UTC+7), as everywhere in VietMail.
            let t = scheduled_for.saturating_add_millis(7 * 3_600_000).to_civil();
            let title = subject.as_deref().filter(|s| !s.trim().is_empty()).unwrap_or("(Không có tiêu đề)");
            format!(
                "Đã gửi bù thư hẹn giờ \u{201c}{title}\u{201d} (hẹn {:02}:{:02} {:02}/{:02}/{}): VietMail không mở vào giờ hẹn.",
                t.hour, t.minute, t.day, t.month, t.year
            )
        }
    };
    ("VietMail".to_owned(), body)
}

#[test]
fn a_late_scheduled_send_says_when_it_was_due_in_vietnam_time() {
    let n = vietmail_ports::Notification {
        account: None,
        kind: vietmail_ports::NotificationKind::ScheduledSentLate {
            subject: Some("Báo cáo tuần".into()),
            // 2026-12-17 01:00 UTC = 08:00 in Vietnam.
            scheduled_for: vietmail_core_types::UtcTimestamp::from_millis(1_797_469_200_000),
        },
    };
    let (_, body) = render_notification(&n);
    assert!(body.contains("Báo cáo tuần") && body.contains("08:00 17/12/2026") && body.contains("gửi bù"), "{body}");
}

#[test]
fn grouped_notification_names_the_account() {
    let n = vietmail_ports::Notification {
        account: None,
        kind: vietmail_ports::NotificationKind::NewMail {
            count: 3, address: Some("one@example.org".into()), message: None, sender: None, subject: None,
        },
    };
    assert_eq!(render_notification(&n), ("VietMail · one@example.org".into(), "Bạn có 3 thư mới.".into()));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launcher_directory_overrides_the_standalone_default() {
        let launched = PathBuf::from("feco").join("Dữ liệu VietMail");
        let local = PathBuf::from("local");
        assert_eq!(resolve_data_dir(Some(launched.clone().into()), Some(local.clone().into())), launched);
        assert_eq!(resolve_data_dir(Some(OsString::new()), Some(local.clone().into())), local.join("VietMail"));
        assert_eq!(resolve_data_dir(None, Some(local.clone().into())), local.join("VietMail"));
        assert_eq!(resolve_data_dir(None, None), PathBuf::from("VietMail"));
    }
}
