//! Account lifecycle (multi-account spec): attach with capability discovery, isolation,
//! removal, sign-in recovery, and each account's background sync/push loop.

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::Notify;
use vietmail_core_types::{AccountId, AccountRecord, ErrorCode};
use vietmail_ports::MailBackend;

use crate::api::{CommandResult, DomainEvent};
use crate::core::{AccountRuntime, Core, is_auth, is_transient, lock};
use crate::sync::SyncDepth;

const MIN_BACKOFF: Duration = Duration::from_secs(1);
const MAX_BACKOFF: Duration = Duration::from_secs(300);
const INBOX_INTERVAL: Duration = Duration::from_secs(5);

impl Core {
    /// Connects an account: stores its discovered capabilities and starts its loop.
    pub(crate) async fn attach(&self, mut record: AccountRecord, backend: Arc<dyn MailBackend>) -> Result<AccountRecord, ErrorCode> {
        match backend.capabilities().await {
            Ok(caps) => record.capabilities = caps,
            // Offline at start-up: keep the last known table, sync catches up later.
            Err(e) if is_transient(&e) => {}
            Err(e) => return Err(e),
        }
        let known = self.blocking(|| self.store.accounts())?.iter().any(|a| a.id == record.id);
        let stored = record.clone();
        self.blocking(|| self.store.put_account(stored))?;
        self.install_runtime(record.id, Arc::clone(&backend));
        self.recover_outbox(record.id)?;
        self.reattach_children(record.id, &backend).await?;
        if !known {
            self.emit(DomainEvent::AccountAdded { account: record.id });
        }
        Ok(record)
    }

    /// (Re)places the in-memory runtime of an account and starts its loop when enabled.
    pub(crate) fn install_runtime(&self, account: AccountId, backend: Arc<dyn MailBackend>) {
        let kick = Arc::new(Notify::new());
        let worker = match (self.config.background, self.me.upgrade(), tokio::runtime::Handle::try_current()) {
            (true, Some(core), Ok(handle)) => {
                let (b, k) = (Arc::clone(&backend), Arc::clone(&kick));
                Some(handle.spawn(account_loop(core, account, b, k)))
            }
            _ => None,
        };
        let runtime = AccountRuntime {
            backend,
            auth_required: false,
            sync_lock: Arc::default(),
            outbox_lock: Arc::default(),
            kick,
            worker,
        };
        if let Ok(mut map) = lock(&self.accounts)
            && let Some(old) = map.insert(account, runtime)
            && let Some(w) = old.worker
        {
            w.abort();
        }
    }

    /// Forgets an account: credentials from the OS vault and RAM always, local data when asked.
    pub(crate) fn remove_account(&self, account: AccountId, purge_local_data: bool) -> Result<(), ErrorCode> {
        for child in self.children(account)? {
            self.remove_account(child.id, true)?;
        }
        let runtime = lock(&self.accounts)?.remove(&account);
        if let Some(w) = runtime.and_then(|rt| rt.worker) {
            w.abort();
        }
        self.blocking(|| self.secrets.delete_all_for(account))?;
        lock(&self.indexes)?.remove(&account);
        if purge_local_data {
            self.blocking(|| self.store.purge_account(account))?;
        }
        self.emit(DomainEvent::AccountRemoved { account });
        Ok(())
    }

    pub(crate) fn cmd_resume(&self, account: AccountId) -> Result<CommandResult, ErrorCode> {
        let mut map = lock(&self.accounts)?;
        let rt = map.get_mut(&account).ok_or(ErrorCode::NetworkUnavailable)?;
        rt.auth_required = false;
        rt.kick.notify_one();
        Ok(CommandResult::Done)
    }

    /// Outbox run under the account's outbox lock.
    pub(crate) async fn run_outbox(&self, account: AccountId) -> Result<u32, ErrorCode> {
        let lock = self.outbox_lock(account)?;
        let _one_at_a_time = lock.lock().await;
        self.process_outbox(account).await
    }

    /// Accounts with a live connection (outbox worker targets).
    pub(crate) fn attached(&self) -> Vec<AccountId> {
        lock(&self.accounts).map(|m| m.keys().copied().collect()).unwrap_or_default()
    }
}

/// ±25 % jitter, so many clients do not reconnect in lockstep.
fn jittered(core: &Core, base: Duration) -> Duration {
    let spread = u64::from(core.clock.monotonic().subsec_nanos() % 500);
    base.mul_f64(0.75) + base.mul_f64(f64::from(u32::try_from(spread).unwrap_or(0)) / 1000.0)
}

/// Sync, then wait for a server push (IMAP IDLE / JMAP EventSource) or a local kick; back off
/// exponentially with jitter while the server is unreachable; park while sign-in is needed.
///
/// Check Inbox even when push stays silent. Keep the full mailbox deadline independent
/// of quick passes and retry with a full pass after a failure.
async fn account_loop(core: Arc<Core>, account: AccountId, backend: Arc<dyn MailBackend>, kick: Arc<Notify>) {
    let mut backoff = MIN_BACKOFF;
    let mut depth = SyncDepth::Full;
    let mut last_full = tokio::time::Instant::now();
    loop {
        match core.sync_account_at(account, depth).await {
            Ok(_) => {
                backoff = MIN_BACKOFF;
                if depth == SyncDepth::Full {
                    last_full = tokio::time::Instant::now();
                }
            }
            Err(e) if is_auth(&e) => {
                depth = SyncDepth::Full;
                kick.notified().await;
                continue;
            }
            Err(_) => {
                depth = SyncDepth::Full;
                tokio::select! {
                    () = tokio::time::sleep(jittered(&core, backoff)) => {}
                    () = kick.notified() => {}
                }
                backoff = (backoff * 2).min(MAX_BACKOFF);
                continue;
            }
        }
        // A quick pass must not restart the full mailbox refresh interval.
        let remaining = core.config.push_timeout.saturating_sub(last_full.elapsed());
        let timeout = remaining.min(INBOX_INTERVAL);
        let push = Arc::clone(&backend);
        let mut wait = Box::pin(async move { push.wait_for_change(timeout).await });
        let quick = tokio::select! {
            r = &mut wait => match r {
                Ok(_) => true,
                Err(e) => {
                    core.on_server_error(account, &e);
                    tokio::time::sleep(jittered(&core, backoff)).await;
                    backoff = (backoff * 2).min(MAX_BACKOFF);
                    false
                }
            },
            () = kick.notified() => {
                if backend.interrupt_idle() {
                    // The command connection can sync immediately. Drain the independent
                    // IDLE connection under its mutex; never lose a change racing DONE.
                    let wake = Arc::clone(&kick);
                    tokio::spawn(async move {
                        if !matches!(tokio::time::timeout(INBOX_INTERVAL, wait).await,
                            Ok(Ok(vietmail_ports::PushSignal::Idle)))
                        {
                            wake.notify_one();
                        }
                    });
                }
                true
            },
        };
        depth = if quick && last_full.elapsed() < core.config.push_timeout { SyncDepth::Inbox } else { SyncDepth::Full };
    }
}

/// The outbox worker: every tick, sends what is due on every connected account.
pub(crate) async fn outbox_loop(core: Arc<Core>) {
    loop {
        tokio::time::sleep(core.config.outbox_tick).await;
        for account in core.blocking(|| core.store.accounts()).unwrap_or_default() {
            let _ = core.wake_snoozed(account.id);
        }
        for account in core.attached() {
            // Failures are recorded on the items themselves (and as events).
            let _ = core.run_outbox(account).await;
        }
    }
}
