//! The engine runs on its own tokio runtime; the UI thread never waits on it.
//!
//! The UI hands the bridge a job (an async closure over the [`Host`]) with a tag of its own;
//! the answer comes back tagged, through a channel the UI drains once per frame, together with
//! every [`DomainEvent`]. Each delivery wakes the UI with a repaint request.

use std::future::Future;
use std::path::PathBuf;
use std::sync::{Arc, mpsc};

use tokio::sync::broadcast::error::RecvError;
use tokio::task::AbortHandle;
use vietmail_core_types::{AccountRecord, ErrorCode};
use vietmail_engine::{CommandResult, DomainEvent, QueryResult};
use vietmail_host::Host;
use vietmail_host::feco::FecoSessionStatus;

/// What a job produced. Moved once through a channel per answer: boxing would buy nothing.
#[derive(Debug)]
#[allow(clippy::large_enum_variant)]
pub enum Done {
    Command(CommandResult),
    Query(QueryResult),
    Account(AccountRecord),
    /// The settled V-Launcher sign-in (`Host::connect_feco`).
    Veco(FecoSessionStatus),
    /// An account's AI set-up (`Query::AiSettings`) and whether the build can link Gemini
    /// (`Host::gemini_available`).
    AiSettings { result: QueryResult, gemini_available: bool },
    /// VietCalendar was opened, on the event itself or with a file to import
    /// (`Host::open_in_vietcalendar`).
    VietCalendar { to_import: Option<PathBuf> },
}

/// Delivered to the UI.
#[derive(Debug)]
#[allow(clippy::large_enum_variant)]
pub enum Update<T> {
    Reply { tag: T, result: Result<Done, ErrorCode> },
    Event(DomainEvent),
}

/// Wakes the UI after a delivery.
pub type Waker = Arc<dyn Fn() + Send + Sync>;

/// The engine side of the UI.
pub struct Bridge<T> {
    runtime: Arc<tokio::runtime::Runtime>,
    host: Arc<Host>,
    tx: mpsc::Sender<Update<T>>,
    rx: mpsc::Receiver<Update<T>>,
    wake: Waker,
}

impl<T: Send + 'static> Bridge<T> {
    /// Starts forwarding domain events.
    #[must_use]
    pub fn new(runtime: Arc<tokio::runtime::Runtime>, host: Arc<Host>, wake: Waker) -> Self {
        let (tx, rx) = mpsc::channel();
        let mut events = host.engine().subscribe();
        let events_tx = tx.clone();
        let events_wake = Arc::clone(&wake);
        runtime.spawn(async move {
            loop {
                match events.recv().await {
                    Ok(event) => {
                        if events_tx.send(Update::Event(event)).is_err() {
                            break;
                        }
                        events_wake();
                    }
                    Err(RecvError::Lagged(_)) => {}
                    Err(RecvError::Closed) => break,
                }
            }
        });
        Self { runtime, host, tx, rx, wake }
    }

    /// Runs `job` on the engine runtime; its result arrives tagged with `tag`.
    pub fn run<F, Fut>(&self, tag: T, job: F)
    where
        F: FnOnce(Arc<Host>) -> Fut + Send + 'static,
        Fut: Future<Output = Result<Done, ErrorCode>> + Send + 'static,
    {
        let _ = self.run_abortable(tag, job);
    }

    /// Like [`Self::run`], for a job the user may stop (a browser sign-in that waits minutes):
    /// an aborted job sends nothing.
    pub fn run_abortable<F, Fut>(&self, tag: T, job: F) -> AbortHandle
    where
        F: FnOnce(Arc<Host>) -> Fut + Send + 'static,
        Fut: Future<Output = Result<Done, ErrorCode>> + Send + 'static,
    {
        let host = Arc::clone(&self.host);
        let tx = self.tx.clone();
        let wake = Arc::clone(&self.wake);
        self.runtime
            .spawn(async move {
                let result = job(host).await;
                // The UI is gone when the send fails: nothing left to tell.
                let _ = tx.send(Update::Reply { tag, result });
                wake();
            })
            .abort_handle()
    }

    /// Everything delivered since the last call.
    pub fn drain(&self) -> Vec<Update<T>> {
        self.rx.try_iter().collect()
    }

    /// A handle for a window that runs its own engine jobs and reads their answers itself
    /// (Cài đặt › Bảo mật), without a tag of the app's.
    #[must_use]
    pub fn link(&self) -> EngineLink {
        EngineLink { runtime: Arc::clone(&self.runtime), host: Arc::clone(&self.host), wake: Arc::clone(&self.wake) }
    }
}

/// Runs engine jobs for one window; each answer comes back on the job's own channel.
#[derive(Clone)]
pub struct EngineLink {
    runtime: Arc<tokio::runtime::Runtime>,
    host: Arc<Host>,
    wake: Waker,
}

impl EngineLink {
    /// Runs `job` on the engine runtime; its answer arrives on the returned channel (and wakes
    /// the UI). Dropping the receiver drops the answer.
    pub fn spawn<R, F, Fut>(&self, job: F) -> mpsc::Receiver<Result<R, ErrorCode>>
    where
        R: Send + 'static,
        F: FnOnce(Arc<Host>) -> Fut + Send + 'static,
        Fut: Future<Output = Result<R, ErrorCode>> + Send + 'static,
    {
        self.spawn_abortable(job).0
    }

    /// Like [`Self::spawn`], for a job the user may stop: aborting drops the job's future (and
    /// whatever it owns) and sends nothing.
    pub fn spawn_abortable<R, F, Fut>(&self, job: F) -> (mpsc::Receiver<Result<R, ErrorCode>>, AbortHandle)
    where
        R: Send + 'static,
        F: FnOnce(Arc<Host>) -> Fut + Send + 'static,
        Fut: Future<Output = Result<R, ErrorCode>> + Send + 'static,
    {
        let (tx, rx) = mpsc::channel();
        let host = Arc::clone(&self.host);
        let wake = Arc::clone(&self.wake);
        let task = self.runtime.spawn(async move {
            let _ = tx.send(job(host).await);
            wake();
        });
        (rx, task.abort_handle())
    }

    /// The AI answer arriving right now, word by word (Claude Code).
    #[must_use]
    pub fn ai_stream(&self) -> tokio::sync::watch::Receiver<vietmail_host::ai_cli::AiStream> {
        self.host.ai_stream()
    }

    /// Keeps a Claude Code process waiting for `account`'s `model`, or (`None`) ends it.
    pub fn keep_ai_warm(&self, want: Option<(vietmail_core_types::AccountId, String)>) {
        let host = Arc::clone(&self.host);
        drop(self.runtime.spawn(async move { host.ai_cli_keep_warm(want).await }));
    }

    /// Ends the waiting Claude Code process at once (the app closes).
    pub fn ai_shutdown(&self) {
        self.host.ai_cli_shutdown();
    }
}
