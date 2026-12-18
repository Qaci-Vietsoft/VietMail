//! `EngineFacade`: the one entry point of the Core for every frontend.

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex};

use tokio::runtime::Runtime;
use tokio::sync::broadcast;
use vietmail_core_types::{AccountRecord, ErrorCode, Keyword, MailboxRole, RequiredCapability};
use vietmail_ports::MailBackend;

use crate::accounts::outbox_loop;
use crate::api::{
    AccountStatus, AccountView, Command, CommandResult, DomainEvent, MailboxView, Query, QueryResult,
};
use crate::core::{Core, EngineConfig, EngineDeps, lock};
use crate::messages::LABEL_NAMES;

/// Events kept for a slow subscriber before it starts missing some.
const EVENT_BUFFER: usize = 1024;

/// The Core's facade: async commands and queries over serde DTOs plus a domain event stream,
/// all served from the engine's own tokio runtime (callers may use any executor).
pub struct EngineFacade {
    core: Arc<Core>,
    runtime: Option<Runtime>,
}

impl EngineFacade {
    /// Builds the engine. Nothing runs until [`EngineFacade::start`].
    ///
    /// # Errors
    /// `engine_shut_down` when the runtime's threads cannot be created.
    pub fn new(deps: EngineDeps, config: EngineConfig) -> Result<Self, ErrorCode> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("vietmail-engine")
            .enable_all()
            .build()
            .map_err(|_| ErrorCode::EngineShutDown)?;
        let (events, _) = broadcast::channel(EVENT_BUFFER);
        let core = Arc::new_cyclic(|me| Core {
            me: me.clone(),
            store: deps.store,
            secrets: deps.secrets,
            clock: deps.clock,
            notifier: deps.notifier,
            crypto: deps.crypto,
            unsubscribe: deps.unsubscribe,
            spell_checker: deps.spell_checker,
            cloud_uploader: deps.cloud_uploader,
            print_service: deps.print_service,
            calendar_bridge: deps.calendar_bridge,
            suite_launcher: deps.suite_launcher,
            attachment_writer: deps.attachment_writer,
            attachment_text: deps.attachment_text,
            ai: deps.ai,
            speech: deps.speech,
            text_cache: Mutex::new(crate::search::TextCache::default()),
            config,
            events,
            accounts: Mutex::new(HashMap::new()),
            indexes: Mutex::new(HashMap::new()),
        });
        Ok(Self { core, runtime: Some(runtime) })
    }

    /// A new subscription to every [`DomainEvent`] from now on.
    #[must_use]
    pub fn subscribe(&self) -> broadcast::Receiver<DomainEvent> {
        self.core.events.subscribe()
    }

    /// Recovers the outbox after a restart (uncertain items are flagged for review) and starts
    /// the outbox worker when background work is enabled.
    ///
    /// # Errors
    /// Storage errors.
    pub async fn start(&self) -> Result<(), ErrorCode> {
        self.run(|core| async move {
            for account in core.blocking(|| core.store.accounts())? {
                core.recover_outbox(account.id)?;
                // A wake time that passed while the application was closed.
                core.wake_snoozed(account.id)?;
            }
            if core.config.background {
                tokio::spawn(outbox_loop(Arc::clone(&core)));
            }
            Ok(())
        })
        .await
    }

    /// Connects an account to its server (built by the composition root with its credentials)
    /// and discovers its capabilities. Its shared mailboxes already mounted reconnect too.
    ///
    /// # Errors
    /// The backend's error when capability discovery fails for a reason other than the
    /// network; storage errors.
    pub async fn attach_account(&self, record: AccountRecord, backend: Arc<dyn MailBackend>) -> Result<AccountRecord, ErrorCode> {
        self.run(move |core| async move { core.attach(record, backend).await }).await
    }

    /// Runs a command.
    ///
    /// # Errors
    /// The command's [`ErrorCode`].
    pub async fn execute(&self, command: Command) -> Result<CommandResult, ErrorCode> {
        self.run(move |core| async move { core.execute(command).await }).await
    }

    /// Runs a query.
    ///
    /// # Errors
    /// The query's [`ErrorCode`].
    pub async fn query(&self, query: Query) -> Result<QueryResult, ErrorCode> {
        self.run(move |core| async move { core.query(query).await }).await
    }

    fn run<F, Fut, T>(&self, f: F) -> impl Future<Output = Result<T, ErrorCode>> + use<F, Fut, T>
    where
        F: FnOnce(Arc<Core>) -> Fut,
        Fut: Future<Output = Result<T, ErrorCode>> + Send + 'static,
        T: Send + 'static,
    {
        let task = self.runtime.as_ref().map(|rt| rt.spawn(f(Arc::clone(&self.core))));
        async move {
            match task {
                Some(handle) => handle.await.map_err(|_| ErrorCode::EngineShutDown)?,
                None => Err(ErrorCode::EngineShutDown),
            }
        }
    }
}

impl Drop for EngineFacade {
    fn drop(&mut self) {
        if let Some(rt) = self.runtime.take() {
            // Allowed from inside another runtime, unlike a blocking shutdown.
            rt.shutdown_background();
        }
    }
}

impl Core {
    async fn execute(&self, command: Command) -> Result<CommandResult, ErrorCode> {
        match command {
            Command::SyncNow { account } => Ok(CommandResult::Synced { report: self.sync_account(account).await? }),
            Command::LoadOlder { account, mailbox, page_size } => self.load_older(account, mailbox, page_size).await,
            Command::ResumeAccount { account } => self.cmd_resume(account),
            Command::RemoveAccount { account, purge_local_data } => {
                self.remove_account(account, purge_local_data)?;
                Ok(CommandResult::Done)
            }
            Command::RefreshSharedMailboxes { account } => self.cmd_refresh_shared(account).await,
            Command::SetKeyword { account, message, keyword, set } => self.cmd_set_keyword(account, message, keyword, set),
            Command::MoveMessage { account, message, from, to } => self.cmd_move(account, message, from, to),
            Command::DeleteMessage { account, message } => self.cmd_delete(account, message),
            Command::AddLabel { account, message, label } => self.cmd_label(account, message, &label, true).await,
            Command::RemoveLabel { account, message, label } => self.cmd_label(account, message, &label, false).await,
            Command::LoadBody { account, message } => self.cmd_load_body(account, message).await,
            Command::OpenServerHit { account, hit } => self.cmd_open_server_hit(account, hit).await,
            Command::SetWorkflow { account, message, status, assignee } => {
                self.cmd_set_workflow(account, message, status, assignee).await
            }
            Command::CreateFolder { account, name, parent } => {
                Ok(CommandResult::Mailbox { mailbox: self.create_folder(account, &name, parent).await? })
            }
            Command::RenameFolder { account, mailbox, name } => self.rename_or_move(account, mailbox, Some(&name), None).await,
            Command::MoveFolder { account, mailbox, parent } => self.rename_or_move(account, mailbox, None, Some(parent)).await,
            Command::DeleteFolder { account, mailbox } => self.delete_folder(account, mailbox).await,
            Command::SaveRules { account, rules } => self.cmd_save_rules(account, rules).await,
            Command::PutAttachment { account, data } => Ok(CommandResult::Attachment { blob: self.put_blob(account, &data)? }),
            Command::CreateDraft { account, kind } => self.cmd_create_draft(account, kind, false).await,
            Command::CreateAgentDraft { account, kind } => self.cmd_create_draft(account, kind, true).await,
            Command::UpdateDraft { account, draft, content } => self.cmd_update_draft(account, draft, content),
            Command::AutosaveDraft { account, draft, content } => self.update_draft(account, draft, content, false),
            Command::ChangeDraftFrom { account, draft, to_account } => self.cmd_change_from(account, draft, to_account).await,
            Command::DiscardDraft { account, draft } => self.cmd_discard_draft(account, draft),
            Command::SetSignatures { account, signatures } => self.cmd_set_signatures(account, signatures).await,
            Command::SaveTemplate { account, content } => self.cmd_save_template(account, content).await,
            Command::ConvertAttachmentsToLinks { account, draft } => {
                self.cmd_convert_attachments_to_links(account, draft).await
            }
            Command::Send { account, draft, schedule, acknowledge_no_attachment } => {
                let r = self.cmd_send(account, draft, schedule, acknowledge_no_attachment)?;
                self.kick(account);
                Ok(r)
            }
            Command::UndoSend { account, item } => self.cmd_undo_send(account, item),
            Command::CancelScheduled { account, item } => self.cmd_cancel_scheduled(account, item).await,
            Command::RetrySend { account, item } => self.cmd_retry_send(account, item),
            Command::ResolveReview { account, item, resolution } => self.cmd_resolve_review(account, item, resolution),
            Command::ProcessOutbox { account } => {
                self.run_outbox(account).await?;
                Ok(CommandResult::Done)
            }
            Command::ReadMessage { account, message } => self.cmd_read_message(account, message).await,
            Command::StartReadAloud { account, message, locale, rate } => {
                let speech = self.speech(RequiredCapability::TextToSpeech)?;
                let document = self.immersive_document(account, message)?;
                self.blocking(|| speech.speak(&document.text, &locale, rate))?;
                Ok(CommandResult::Done)
            }
            Command::PauseReadAloud => self.speech_control(RequiredCapability::TextToSpeech, |s| s.pause_speaking()),
            Command::ResumeReadAloud => self.speech_control(RequiredCapability::TextToSpeech, |s| s.resume_speaking()),
            Command::StopReadAloud => self.speech_control(RequiredCapability::TextToSpeech, |s| s.stop_speaking()),
            Command::StartDictation { locale } => self.speech_control(RequiredCapability::SpeechRecognition, |s| {
                s.start_dictation(&locale)
            }),
            Command::PauseDictation => self.speech_control(RequiredCapability::SpeechRecognition, |s| s.pause_dictation()),
            Command::StopDictation => self.speech_control(RequiredCapability::SpeechRecognition, |s| s.stop_dictation()),
            Command::PollDictation => {
                let speech = self.speech(RequiredCapability::SpeechRecognition)?;
                Ok(CommandResult::DictationEvents { events: self.blocking(|| speech.poll_dictation())? })
            }
            Command::ApplyDictation { account, draft, target, cursor_char, text, is_final } => {
                self.apply_dictation(account, draft, target, cursor_char, &text, is_final)
            }
            Command::ExportPrint { account, message } => self.cmd_export_print(account, message).await,
            Command::PrintMessage { account, message } => self.cmd_print(account, message).await,
            Command::ImportPkcs12 { account, pfx, password } => self.cmd_import_pkcs12(account, pfx, &password),
            Command::SetSmimeIdentity { account, handle } => self.cmd_set_smime_identity(account, &handle),
            Command::SetPgpIdentity { account, certificate, signing, decryption } => {
                self.cmd_set_pgp_identity(account, certificate, signing, decryption)
            }
            Command::UseOwnPgpKey { account, certificate } => self.cmd_use_own_pgp_key(account, certificate),
            Command::ImportPublicKey { account, data } => self.cmd_import_public_key(account, &data),
            Command::ConfirmKeyFingerprint { account, fingerprint } => self.cmd_confirm_fingerprint(account, &fingerprint),
            Command::AllowRemoteImages { account, sender, allow } => self.cmd_allow_remote_images(account, &sender, allow),
            Command::SetSecurityPolicy { account, policy } => self.cmd_set_security_policy(account, policy),
            Command::SetPinned { account, message, pinned } => self.cmd_set_pinned(account, message, pinned),
            Command::Snooze { account, message, wake_at } => self.cmd_snooze(account, message, wake_at),
            Command::Unsnooze { account, message } => self.cmd_unsnooze(account, message),
            Command::Sweep { account, mailbox, sender, mode, to } => self.cmd_sweep(account, mailbox, &sender, mode, to).await,
            Command::SaveQuickSteps { account, steps } => self.cmd_save_quick_steps(account, steps),
            Command::RunQuickStep { account, name, message, mailbox } => self.cmd_run_quick_step(account, &name, message, mailbox).await,
            Command::SetFocusOverride { account, sender, focus } => self.cmd_set_focus_override(account, &sender, focus),
            Command::SendReadReceipt { account, message } => self.cmd_send_read_receipt(account, message).await,
            Command::DeclineReadReceipt { account, message } => self.cmd_decline_read_receipt(account, message).await,
            Command::SetAutoReply { account, reply } => self.cmd_set_auto_reply(account, reply).await,
            Command::ConfirmForwarding { account, target } => self.cmd_confirm_forwarding(account, &target),
            Command::DisableForwarding { account, target } => self.cmd_disable_forwarding(account, &target).await,
            Command::ArchiveMessage { account, message } => self.cmd_archive(account, message).await,
            Command::UnarchiveMessage { account, message } => self.cmd_unarchive(account, message),
            Command::ReportMessage { account, message, kind } => self.cmd_report(account, message, kind),
            Command::UnreportMessage { account, message, mailboxes, notjunk } => {
                self.cmd_unreport(account, message, &mailboxes, notjunk)
            }
            Command::MarkNotJunk { account, message } => self.cmd_not_junk(account, message),
            Command::Unsubscribe { account, message } => self.cmd_unsubscribe(account, message).await,
            Command::RespondToInvitation { account, message, response } => {
                let r = self.cmd_respond_to_invitation(account, message, response).await?;
                self.kick(account);
                Ok(r)
            }
            Command::RemoveCancelledEvent { account, message } => self.cmd_remove_cancelled_event(account, message).await,
            Command::SaveAttachment { account, message, index, dir } => {
                self.cmd_save_attachment(account, message, index, &dir).await
            }
            Command::OpenAttachment { account, message, index } => self.cmd_open_attachment(account, message, index).await,
            Command::ConfigureAi { account, config, api_key } => self.cmd_configure_ai(account, config, api_key),
            Command::ClearAi { account } => self.cmd_clear_ai(account),
            Command::SummarizeThread { account, message, language } => self.cmd_summarize_thread(account, message, language).await,
            Command::TranslateMessage { account, message, target } => self.cmd_translate_message(account, message, target).await,
            Command::RewriteDraft { account, draft, tone, audience, language } => {
                self.cmd_rewrite_draft(account, draft, tone, audience, language).await
            }
            Command::ComposeWithAi { account, draft, request, selection, language } => {
                self.cmd_compose_with_ai(account, draft, &request, selection.as_deref(), language).await
            }
            Command::SuggestReplies { account, message, language } => self.cmd_suggest_replies(account, message, language).await,
            Command::CreateSmartReplyDraft { account, message, text } => {
                self.cmd_create_smart_reply_draft(account, message, &text).await
            }
        }
    }

    async fn query(&self, query: Query) -> Result<QueryResult, ErrorCode> {
        match query {
            Query::Accounts => {
                let mut accounts = Vec::new();
                for mut record in self.blocking(|| self.store.accounts())? {
                    // Large files as links need storage on the account and an uploader here:
                    // without one, frontends must not offer it (it could only fail).
                    if self.cloud_uploader.is_none() {
                        record.capabilities.cloud_upload_limit = None;
                    }
                    let status = match lock(&self.accounts)?.get(&record.id) {
                        None => AccountStatus::Offline,
                        Some(rt) if rt.auth_required => AccountStatus::AuthRequired,
                        Some(_) => AccountStatus::Active,
                    };
                    let unread = self
                        .all_messages(record.id)?
                        .iter()
                        .filter(|m| !m.mailboxes.is_empty() && is_unread(m))
                        .count();
                    accounts.push(AccountView { record, status, unread: count(unread) });
                }
                Ok(QueryResult::Accounts { accounts })
            }
            Query::Mailboxes { account } => {
                let mut mailboxes = Vec::new();
                for record in self.mailboxes(account)? {
                    let msgs = self.messages_in(account, record.id)?;
                    let unread = msgs.iter().filter(|m| is_unread(m)).count();
                    let rights = record.effective_rights();
                    mailboxes.push(MailboxView { total: count(msgs.len()), unread: count(unread), rights, record });
                }
                Ok(QueryResult::Mailboxes { mailboxes })
            }
            Query::Messages { account, mailbox, page } => {
                let mut messages = self.blocking(|| self.store.messages_in_mailbox(account, mailbox, page))?;
                if self.is_inbox(account, mailbox) {
                    messages.retain(|m| !crate::snooze::is_snoozed(m));
                }
                Ok(QueryResult::Messages { messages })
            }
            Query::Message { account, message } => {
                Ok(QueryResult::Message { message: self.blocking(|| self.store.message(account, message))? })
            }
            Query::Drafts { account } => Ok(QueryResult::Drafts { drafts: self.drafts(account)? }),
            Query::Draft { account, draft } => Ok(QueryResult::Draft { draft: self.draft(account, draft).ok() }),
            Query::Signatures { account } => Ok(QueryResult::Signatures { signatures: self.signatures(account)? }),
            Query::Templates { account } => {
                let messages = match self.mailbox_by_role(account, MailboxRole::Templates) {
                    Ok(t) => self.messages_in(account, t.id)?,
                    Err(_) => Vec::new(),
                };
                Ok(QueryResult::Messages { messages })
            }
            Query::Outbox { account } => Ok(QueryResult::Outbox { items: self.blocking(|| self.store.outbox(account))? }),
            Query::LabelNames { account } => {
                Ok(QueryResult::LabelNames { labels: self.setting(account, LABEL_NAMES)?.unwrap_or_default() })
            }
            Query::Search { account, query, mailbox } => self.query_search(account, &query, mailbox),
            Query::SearchServer { account, query, mailbox, page } => {
                self.query_search_server(account, &query, mailbox, page).await
            }
            Query::Threads { account, mailbox, sort, pinned_first, page, focus } => {
                self.query_threads(account, mailbox, sort, pinned_first, page, focus)
            }
            Query::ThreadsByLabel { account, label, sort, pinned_first, page } => {
                self.query_threads_by_label(account, &label, sort, pinned_first, page)
            }
            Query::QuickSteps { account } => self.query_quick_steps(account),
            Query::SweepTargets { account, mailbox, sender, mode } => {
                Ok(QueryResult::SweepTargets { messages: self.sweep_plan(account, mailbox, &sender, mode, None)? })
            }
            Query::Correspondents { account } => self.query_correspondents(account),
            Query::SecurityPolicy { account } => Ok(QueryResult::SecurityPolicy { policy: self.sender_policy(account)? }),
            Query::StudentTemplates => Ok(Core::query_student_templates()),
            Query::SpellCheck { account, draft } => self.query_spell_check(account, draft),
            Query::SalutationCheck { account, draft } => self.query_salutation(account, draft),
            Query::MessageText { account, message } => self.query_message_text(account, message),
            Query::ImmersiveReader { account, message } => {
                Ok(QueryResult::ImmersiveReader { document: self.immersive_document(account, message)? })
            }
            Query::ReadAloudStatus => {
                let speech = self.speech(RequiredCapability::TextToSpeech)?;
                Ok(QueryResult::ReadAloudStatus { status: self.blocking(|| speech.read_aloud_status())? })
            }
            Query::Attachments { account, message } => self.query_attachments(account, message),
            Query::EInvoices { account, message } => self.query_einvoices(account, message),
            Query::AttachmentMatches { account, message, query } => self.query_attachment_matches(account, message, &query),
            Query::EInvoiceReport { account, messages, format } => self.query_einvoice_report(account, &messages, format),
            Query::Snoozed { account } => self.query_snoozed(account),
            Query::AutoReply { account } => self.query_auto_reply(account),
            Query::ForwardingAlerts { account } => self.query_forwarding_alerts(account),
            Query::AiSettings { account } => self.query_ai_settings(account),
            Query::OwnKeys { account } => self.query_own_keys(account),
            Query::Rules { account } => {
                self.record(account)?;
                Ok(QueryResult::Rules { rules: self.setting(account, crate::sync::RULES)?.unwrap_or_default() })
            }
        }
    }
}

fn is_unread(m: &vietmail_ports::MessageRecord) -> bool {
    Keyword::new(Keyword::SEEN).is_ok_and(|seen| !m.keywords.contains(&seen))
}

fn count(n: usize) -> u64 {
    u64::try_from(n).unwrap_or(u64::MAX)
}
