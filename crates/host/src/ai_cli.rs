//! AI through a command-line tool the user already signed in to on this machine: Codex CLI
//! (ChatGPT plan), Claude Code (Claude plan) or Gemini CLI (Google account).
//!
//! VietMail calls no vendor API here and never sees, reads or stores the tools' tokens: it starts
//! the tool as a child process, hands it the question on stdin, and reads one answer. The tool
//! signs in with its own stored credentials, so the question reaches the vendor under the
//! user's own account (plan limits apply).
//!
//! Every run is tuned for few tokens and a quick answer rather than each tool's own defaults:
//! a small fast model ([`parse::fast_models`]: Claude `haiku`, a flash-class Gemini, Codex's
//! `*-luna`-like model with low reasoning effort) unless the user names one, and Claude Code's
//! long coding system prompt replaced by [`CLAUDE_SYSTEM`].
//!
//! Every run:
//! - starts in a new empty temporary folder (removed afterwards), so the tool sees no file of the
//!   user's around it; it still runs as the user, so this is not a sandbox: the read-only flags
//!   below are what keep it from reading or changing anything;
//! - gets the non-interactive, read-only flags of each tool ([`parse::ask_args`]): Claude Code
//!   with every tool off and `--safe-mode`; Codex in its read-only sandbox; Gemini CLI in plan
//!   (read-only) mode. Codex and Gemini CLI have no switch to skip the user's own instruction
//!   files, so their question opens with [`parse::ONLY_THIS`];
//! - takes the question on stdin only, never as an argument;
//! - has no console window (`CREATE_NO_WINDOW`), its output bounded ([`MAX_OUTPUT`]) and its
//!   time bounded ([`ASK_TIMEOUT`]);
//! - is stopped with its whole process tree when it times out or its caller drops the future
//!   (the user pressed "Dừng"): npm installs `.cmd` shims, so the real tool runs as a child of
//!   `cmd.exe` and ending `cmd.exe` alone would leave it running. On macOS a tool gets a process
//!   group of its own, and the group is ended.
//!
//! Claude Code answers word by word ([`AiCli::stream`]) and can be started ahead of the question
//! ([`AiCli::keep_warm`]): one spare process waits, signed in and loaded, for its one message,
//! which saves the second or two Claude Code takes to start. A spare runs exactly like any other
//! run (same flags, its own empty folder) and is ended, with its tree, when it is no longer
//! wanted ([`SPARE_IDLE`] after the last request for it), when the model or the account changes,
//! and when the app closes ([`AiCli::shutdown`]).
//!
//! Nothing here installs a tool or runs a sign-in: the commands are only given to show.

mod mail;
mod parse;

use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::sync::watch;
use vietmail_core_types::{AccountId, AiCliTool};

pub use mail::{AiRouter, task_message};
pub use parse::{CLAUDE_FAST_MODEL, CLAUDE_SYSTEM, GEMINI_FAST_MODEL, ONLY_THIS, Usage, preview};
pub use vietmail_core_types::AiCliError;

/// How long a spare process waits after the last request for one.
pub const SPARE_IDLE: Duration = Duration::from_secs(60);
/// The oldest a spare process may get before a fresh one replaces it.
const SPARE_MAX_AGE: Duration = Duration::from_secs(10 * 60);

/// The longest a question may take.
pub const ASK_TIMEOUT: Duration = Duration::from_secs(180);
/// The longest a sign-in check may take.
pub const STATUS_TIMEOUT: Duration = Duration::from_secs(20);
/// The most read from each of stdout, stderr and Codex's reply file.
pub const MAX_OUTPUT: usize = 1024 * 1024;
/// The longest question accepted (bytes).
pub const MAX_PROMPT: usize = 128 * 1024;
/// The longest answer kept (characters).
pub const MAX_ANSWER_CHARS: usize = 32 * 1024;
/// The largest `models_cache.json` read.
const MAX_MODEL_CACHE: u64 = 4 * 1024 * 1024;

/// `CREATE_NO_WINDOW`: a console program started from the GUI opens no window.
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Whether a tool is signed in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignIn {
    SignedIn,
    SignedOut,
    /// Gemini CLI with `GEMINI_API_KEY` set: it bills that key, not the Google account.
    ApiKey,
    /// The tool cannot say (Gemini CLI keeping its sign-in in the OS credential store, a check
    /// that timed out): a test question tells.
    Unknown,
}

/// One tool on this machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolStatus {
    pub tool: AiCliTool,
    /// Where it is installed (`None`: not found).
    pub program: Option<PathBuf>,
    pub sign_in: SignIn,
    /// What `--version` printed (checked for Gemini CLI only).
    pub version: Option<String>,
    /// Installed, but without the read-only flags VietMail needs: never run.
    pub outdated: bool,
}

impl ToolStatus {
    /// Installed, recent enough, and known to be signed in (or to use an API key).
    #[must_use]
    pub fn usable(&self) -> bool {
        self.program.is_some() && !self.outdated && matches!(self.sign_in, SignIn::SignedIn | SignIn::ApiKey)
    }
}

/// The tool "Thiết lập tự động" picks: the first usable one, in [`AiCliTool::ALL`] order
/// (fastest and cheapest first: Claude Code, Gemini CLI, then Codex, whose agent prompt alone
/// is some 30 000 tokens a question).
#[must_use]
pub fn auto_choice(statuses: &[ToolStatus]) -> Option<AiCliTool> {
    AiCliTool::ALL.into_iter().find(|tool| statuses.iter().any(|s| s.tool == *tool && s.usable()))
}

/// What an answer is for: who shows it while it arrives ([`AiCli::stream`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AiTask {
    #[default]
    Test,
    Summarize,
    Translate,
    SmartReplies,
    Rewrite,
    /// "Viết cùng AI" in the compose window.
    Compose,
}

/// The answer arriving right now: request `seq` (counted from 1) for `task`, its text so far
/// ([`preview`]: the text of a JSON answer, not the JSON).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AiStream {
    pub seq: u64,
    pub task: AiTask,
    pub text: String,
}

/// A tool's answer.
#[derive(Debug, Clone, PartialEq)]
pub struct AiCliAnswer {
    pub text: String,
    /// The model that answered (empty: the tool's default).
    pub model: String,
    /// Wall time of the whole question, refused models included.
    pub elapsed: Duration,
    /// From the question to the first word of the answer (tools that stream it: Claude Code).
    pub first_token: Option<Duration>,
    /// A process started ahead of the question answered.
    pub warm: bool,
    /// Tokens and cost of the answering call, as far as the tool reports them.
    pub usage: Usage,
    /// Another model answered than the one asked for, and the account uses this tool: whether
    /// it was saved as the account's model (`None`: nothing to save).
    pub saved: Option<Result<(), vietmail_core_types::ErrorCode>>,
}

/// Runs the tools. Remembers, per tool, the model that last answered, and whether the Gemini
/// CLI found at a path has the flags VietMail needs; holds at most one spare Claude Code.
#[derive(Debug)]
pub struct AiCli {
    working: Mutex<HashMap<AiCliTool, String>>,
    gemini_flags: Mutex<HashMap<PathBuf, bool>>,
    spare: Arc<Mutex<Option<Spare>>>,
    spares: AtomicU64,
    stream: watch::Sender<AiStream>,
}

impl Default for AiCli {
    fn default() -> Self {
        Self {
            working: Mutex::default(),
            gemini_flags: Mutex::default(),
            spare: Arc::default(),
            spares: AtomicU64::new(0),
            stream: watch::channel(AiStream::default()).0,
        }
    }
}

/// A Claude Code process started ahead of its question, waiting for it on stdin.
struct Spare {
    id: u64,
    owner: AccountId,
    program: PathBuf,
    model: String,
    born: Instant,
    /// Ended when no one asked for it since [`SPARE_IDLE`].
    wanted_until: Instant,
    started: Started,
}

impl std::fmt::Debug for Spare {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Spare").field("id", &self.id).field("model", &self.model).finish_non_exhaustive()
    }
}

impl Spare {
    /// Still running: a spare that exited (signed out, killed) is of no use.
    fn alive(&mut self) -> bool {
        match self.started.tree.child.try_wait() {
            Ok(None) => true,
            Ok(Some(_)) => {
                self.started.tree.reaped = true;
                false
            }
            Err(_) => false,
        }
    }
}

/// Ends a process tree off the async threads (`taskkill` is waited for).
fn discard(spare: Option<Spare>) {
    let Some(spare) = spare else { return };
    match tokio::runtime::Handle::try_current() {
        Ok(rt) => drop(rt.spawn_blocking(move || drop(spare))),
        Err(_) => drop(spare),
    }
}

impl AiCli {
    /// Where `tool` is installed.
    #[must_use]
    pub fn locate(tool: AiCliTool) -> Option<PathBuf> {
        parse::locate(tool, &parse::SearchDirs::from_env(), cfg!(windows), runnable)
    }

    /// Every tool, checked at the same time, in [`AiCliTool::ALL`] order.
    pub async fn status_all(&self) -> Vec<ToolStatus> {
        let (claude, gemini, codex) =
            tokio::join!(self.status(AiCliTool::Claude), self.status(AiCliTool::Gemini), self.status(AiCliTool::Codex));
        vec![claude, gemini, codex]
    }

    /// Whether `tool` is installed and signed in, and for Gemini CLI its version and whether it
    /// has the read-only flags. Reads no credential: Claude Code and Codex answer their own
    /// status command; for Gemini CLI only the presence of its sign-in file is looked at.
    pub async fn status(&self, tool: AiCliTool) -> ToolStatus {
        let Some(program) = Self::locate(tool) else {
            return ToolStatus { tool, program: None, sign_in: SignIn::SignedOut, version: None, outdated: false };
        };
        let (mut version, mut outdated) = (None, false);
        if tool == AiCliTool::Gemini {
            let version_arg = [OsString::from("--version")];
            let (v, supported) = tokio::join!(
                run(&program, &version_arg, b"", STATUS_TIMEOUT, |_| Ok(())),
                self.gemini_supported(&program, true)
            );
            version = v.ok().and_then(|(out, ())| parse::version(&out.stdout));
            outdated = supported == Some(false);
        }
        let sign_in = match parse::status_args(tool) {
            None => {
                let file = parse::home_dir().map(|h| h.join(".gemini").join("oauth_creds.json"));
                let key = std::env::var_os("GEMINI_API_KEY").is_some_and(|v| !v.is_empty());
                parse::gemini_sign_in(file.is_some_and(|f| f.is_file()), key)
            }
            Some(args) => {
                let args: Vec<OsString> = args.iter().map(OsString::from).collect();
                match run(&program, &args, b"", STATUS_TIMEOUT, |_| Ok(())).await {
                    Ok((out, _)) if tool == AiCliTool::Claude => parse::claude_sign_in(&out.stdout),
                    Ok((out, _)) => parse::codex_sign_in(&out),
                    Err(_) => SignIn::Unknown,
                }
            }
        };
        ToolStatus { tool, program: Some(program), sign_in, version, outdated }
    }

    /// Whether the Gemini CLI at `program` lists JSON output and the read-only `plan` mode in
    /// its `--help` (remembered per path; `fresh`: look again). `None`: not known.
    async fn gemini_supported(&self, program: &Path, fresh: bool) -> Option<bool> {
        if !fresh && let Some(known) = self.gemini_flags.lock().ok().and_then(|m| m.get(program).copied()) {
            return Some(known);
        }
        let help_arg = [OsString::from("--help")];
        let help = run(program, &help_arg, b"", STATUS_TIMEOUT, |_| Ok(())).await.ok()?.0;
        let supported = parse::gemini_flags_supported(&format!("{}\n{}", help.stdout, help.stderr))?;
        if let Ok(mut m) = self.gemini_flags.lock() {
            m.insert(program.to_path_buf(), supported);
        }
        Some(supported)
    }

    /// The answer arriving right now, word by word (Claude Code only; the others print theirs
    /// at the end).
    #[must_use]
    pub fn stream(&self) -> watch::Receiver<AiStream> {
        self.stream.subscribe()
    }

    /// Asks `tool` one question. Tries `model` (empty: none chosen), then the model that answered
    /// last time, then VietMail's fast choice, then the tool's default; for Codex, then the other
    /// models it lists in its `models_cache.json`, as long as the account refuses the model.
    /// A Gemini CLI without the read-only flags is never run: [`AiCliError::Outdated`]. Claude
    /// Code's answer is published on [`AiCli::stream`] for `task` while it arrives, and a spare
    /// process for the same model answers when there is one.
    ///
    /// Dropping the future stops the tool and its whole process tree.
    ///
    /// # Errors
    /// [`AiCliError`]: the reason, from the tool's own output where it gave one.
    pub async fn ask(
        &self,
        tool: AiCliTool,
        model: &str,
        prompt: &str,
        task: AiTask,
    ) -> Result<AiCliAnswer, AiCliError> {
        let model = model.trim();
        if prompt.trim().is_empty() || prompt.len() > MAX_PROMPT || !parse::model_ok(tool, model) {
            return Err(AiCliError::InvalidRequest);
        }
        let program = Self::locate(tool).ok_or(AiCliError::NotInstalled)?;
        let started = Instant::now();
        if tool == AiCliTool::Gemini && self.gemini_supported(&program, false).await == Some(false) {
            return Err(AiCliError::Outdated { detail: String::new() });
        }
        let mut seq = 0;
        self.stream.send_modify(|s| {
            s.seq += 1;
            s.task = task;
            s.text.clear();
            seq = s.seq;
        });
        let publish = |text: &str| {
            self.stream.send_if_modified(|s| {
                let mine = s.seq == seq && s.text != text;
                if mine {
                    text.clone_into(&mut s.text);
                }
                mine
            });
        };
        let stdin = parse::stdin_text(tool, prompt);
        let mut refused = None;
        for candidate in self.candidates(tool, model) {
            let spare = if tool == AiCliTool::Claude { self.take_spare(&program, &candidate) } else { None };
            let warm = spare.is_some();
            let renew = spare.as_ref().map(|s| (s.owner, s.wanted_until));
            let mut tried =
                ask_once(tool, &program, &candidate, &stdin, spare.map(|s| s.started), started, &publish).await;
            if warm && matches!(&tried, Err((AiCliError::Failed { .. }, false))) {
                // The spare had died (or was ended) before a word came: ask a fresh process.
                tried = ask_once(tool, &program, &candidate, &stdin, None, started, &publish).await;
            }
            if let Some((owner, until)) = renew
                && until > Instant::now()
            {
                // Still wanted: the next question finds a process waiting too.
                self.spawn_spare(owner, program.clone(), candidate.clone(), until);
            }
            match tried {
                Ok((reply, first_token)) => {
                    if let Ok(mut w) = self.working.lock() {
                        w.insert(tool, candidate.clone());
                    }
                    let text = parse::clean_answer(&reply.text, MAX_ANSWER_CHARS);
                    let elapsed = started.elapsed();
                    return Ok(AiCliAnswer {
                        text,
                        model: candidate,
                        elapsed,
                        first_token,
                        warm,
                        usage: reply.usage,
                        saved: None,
                    });
                }
                Err((AiCliError::ModelRefused { detail }, _)) => refused = Some(detail),
                Err((other, _)) => return Err(other),
            }
        }
        Err(AiCliError::ModelRefused { detail: refused.unwrap_or_default() })
    }

    /// The models to try, in order ([`parse::candidates`]).
    fn candidates(&self, tool: AiCliTool, model: &str) -> Vec<String> {
        let last = self.working.lock().ok().and_then(|w| w.get(&tool).cloned());
        let (light, rest) = if tool == AiCliTool::Codex { codex_models() } else { (Vec::new(), Vec::new()) };
        let fast = parse::fast_models(tool, &light);
        parse::candidates(model, last.as_deref(), &fast, &rest)
    }

    /// Keeps one Claude Code process for `owner`'s `model` (empty: VietMail's fast choice)
    /// waiting for its question for the next [`SPARE_IDLE`], or (`None`) ends the spare. A spare
    /// for another account or model is replaced. Call it again while it is still wanted; must be
    /// called on the runtime.
    pub fn keep_warm(&self, want: Option<(AccountId, &str)>) {
        let wanted = want.and_then(|(owner, model)| {
            let model = model.trim();
            if !parse::model_ok(AiCliTool::Claude, model) {
                return None;
            }
            let program = Self::locate(AiCliTool::Claude)?;
            let model = self.candidates(AiCliTool::Claude, model).into_iter().next()?;
            Some((owner, program, model))
        });
        let Some((owner, program, model)) = wanted else {
            discard(self.spare.lock().ok().and_then(|mut s| s.take()));
            return;
        };
        let now = Instant::now();
        let old = {
            let Ok(mut slot) = self.spare.lock() else { return };
            if let Some(spare) = slot.as_mut()
                && spare.owner == owner
                && spare.program == program
                && spare.model == model
                && now.duration_since(spare.born) < SPARE_MAX_AGE
                && spare.alive()
            {
                spare.wanted_until = now + SPARE_IDLE;
                return;
            }
            slot.take()
        };
        discard(old);
        self.spawn_spare(owner, program, model, now + SPARE_IDLE);
    }

    /// Ends the spare process, if any, before the app closes.
    pub fn shutdown(&self) {
        let spare = self.spare.lock().ok().and_then(|mut s| s.take());
        drop(spare);
    }

    /// Whether a spare process is waiting (for tests and the measurements).
    #[must_use]
    pub fn has_spare(&self) -> bool {
        self.spare.lock().is_ok_and(|s| s.is_some())
    }

    /// The spare, when it was started for `program` and `model` and still runs.
    fn take_spare(&self, program: &Path, model: &str) -> Option<Spare> {
        let mut spare = {
            let mut slot = self.spare.lock().ok()?;
            if !slot.as_ref().is_some_and(|s| s.program == program && s.model == model) {
                return None;
            }
            slot.take()?
        };
        if spare.alive() {
            Some(spare)
        } else {
            discard(Some(spare));
            None
        }
    }

    /// Starts a spare Claude Code (replacing none: the slot is empty or holds another one, which
    /// is ended) and the timer that ends it once unwanted.
    fn spawn_spare(&self, owner: AccountId, program: PathBuf, model: String, wanted_until: Instant) {
        let args = |_: &Path| parse::ask_args(AiCliTool::Claude, &model, Path::new(""));
        let Ok(started) = start(&program, args, &parse::CLAUDE_ENV) else { return };
        let id = self.spares.fetch_add(1, Ordering::Relaxed);
        let now = Instant::now();
        let spare = Spare { id, owner, program, model, born: now, wanted_until, started };
        let old = self.spare.lock().ok().and_then(|mut slot| slot.replace(spare));
        discard(old);
        let slot = Arc::downgrade(&self.spare);
        let Ok(rt) = tokio::runtime::Handle::try_current() else { return };
        rt.spawn(async move {
            loop {
                let Some(shared) = slot.upgrade() else { return };
                let wait = {
                    let Ok(mut guard) = shared.lock() else { return };
                    match guard.as_ref() {
                        Some(s) if s.id == id => {
                            let left = s.wanted_until.saturating_duration_since(Instant::now());
                            if left.is_zero() {
                                let ended = guard.take();
                                drop(guard);
                                discard(ended);
                                return;
                            }
                            left
                        }
                        _ => return,
                    }
                };
                drop(shared);
                tokio::time::sleep(wait).await;
            }
        });
    }
}

/// One try with one model, on `spare` when given (else a new process). `Err` says whether any
/// of the answer had arrived.
async fn ask_once(
    tool: AiCliTool,
    program: &Path,
    model: &str,
    stdin: &str,
    spare: Option<Started>,
    asked: Instant,
    publish: &(dyn Fn(&str) + Send + Sync),
) -> Result<(parse::Reply, Option<Duration>), (AiCliError, bool)> {
    let reply_name = "reply.txt";
    let read_reply = |work: &Path| -> Result<Option<String>, RunError> {
        if tool != AiCliTool::Codex {
            return Ok(None);
        }
        read_bounded(&work.join(reply_name))
    };
    let failed = |e: RunError| match e {
        RunError::TimedOut => AiCliError::TimedOut,
        RunError::TooLarge => AiCliError::TooLarge,
        RunError::NotFound => AiCliError::NotInstalled,
        RunError::Io(detail) => AiCliError::Failed { detail },
    };
    let started = match spare {
        Some(started) => started,
        None => {
            // The reply file lives in the work folder; its absolute path is known only once the
            // folder exists, so `start` fills it in.
            let args_for = |work: &Path| parse::ask_args(tool, model, &work.join(reply_name));
            let env: &[(&str, &str)] = if tool == AiCliTool::Claude { &parse::CLAUDE_ENV } else { &[] };
            start(program, args_for, env).map_err(|e| (failed(e), false))?
        }
    };
    let mut raw = String::new();
    let mut first_token = None;
    let mut on_line = |line: &str| {
        if tool != AiCliTool::Claude {
            return;
        }
        if let Some(delta) = parse::claude_delta(line) {
            first_token.get_or_insert_with(|| asked.elapsed());
            raw.push_str(&delta);
            publish(&parse::preview(&raw));
        }
    };
    let finished = finish(started, stdin.as_bytes(), ASK_TIMEOUT, &mut on_line, read_reply).await;
    let streamed = first_token.is_some();
    let (out, reply) = finished.map_err(|e| (failed(e), streamed))?;
    let reply = parse::reply(tool, &out, reply.as_deref()).map_err(|e| (parse::classify(e), streamed))?;
    Ok((reply, first_token))
}

/// Codex's cached model list (`~/.codex/models_cache.json`: names only, no credential), as
/// `(light, rest)` ([`parse::split_codex_models`]).
fn codex_models() -> (Vec<String>, Vec<String>) {
    let Some(path) = parse::home_dir().map(|h| h.join(".codex").join("models_cache.json")) else {
        return (Vec::new(), Vec::new());
    };
    match read_bounded_with(&path, MAX_MODEL_CACHE) {
        Ok(Some(json)) => parse::split_codex_models(&json),
        _ => (Vec::new(), Vec::new()),
    }
}

// ---- running a process -------------------------------------------------------------------------

#[derive(Debug)]
enum RunError {
    TimedOut,
    TooLarge,
    NotFound,
    Io(String),
}

/// Whether `path` is a file this user may start.
fn runnable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    path.is_file()
}

/// Runs `program` with `args` in a new empty folder, writes `stdin` and reads its output; see
/// [`finish`].
async fn run<R>(
    program: &Path,
    args: &[OsString],
    stdin: &[u8],
    timeout: Duration,
    after: impl FnOnce(&Path) -> Result<R, RunError>,
) -> Result<(parse::Printed, R), RunError> {
    let started = start(program, |_| args.to_vec(), &[])?;
    finish(started, stdin, timeout, &mut |_| {}, after).await
}

/// A process started in its own empty folder, its question not written yet.
struct Started {
    // Dropped in this order: the tree is ended before its folder is removed.
    tree: Tree,
    work: Workspace,
    stdin: Option<tokio::process::ChildStdin>,
    stdout: Option<tokio::process::ChildStdout>,
    stderr: Option<tokio::process::ChildStderr>,
}

/// Starts `program` in a new empty temporary folder with the arguments `args` builds for it and
/// `env` added, with no console window.
fn start(program: &Path, args: impl FnOnce(&Path) -> Vec<OsString>, env: &[(&str, &str)]) -> Result<Started, RunError> {
    let work = Workspace::new()?;
    let mut cmd = tokio::process::Command::new(program);
    cmd.args(args(work.path()))
        .envs(env.iter().copied())
        .current_dir(work.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    #[cfg(unix)]
    {
        // A group of its own, so that `end_tree` reaches what the tool starts and nothing else.
        cmd.process_group(0);
        if let Some(path) = parse::SearchDirs::from_env().child_path(program, runnable) {
            cmd.env("PATH", path);
        }
    }
    let mut child = cmd.spawn().map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound { RunError::NotFound } else { RunError::Io(e.to_string()) }
    })?;
    let stdin = child.stdin.take();
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    Ok(Started { tree: Tree { child, reaped: false }, work, stdin, stdout, stderr })
}

/// Writes `stdin` and closes it, reads stdout (line by line, each line to `on_line`) and stderr,
/// each bounded, until the process ends, then calls `after` with the folder before it is
/// removed. `timeout` counts from the write. On a timeout, too much output or when the future is
/// dropped, the whole process tree is ended.
async fn finish<R>(
    started: Started,
    stdin: &[u8],
    timeout: Duration,
    on_line: &mut (dyn FnMut(&str) + Send),
    after: impl FnOnce(&Path) -> Result<R, RunError>,
) -> Result<(parse::Printed, R), RunError> {
    // Declared first, dropped last: the tree is ended before the folder is removed.
    let work = started.work;
    let mut tree = started.tree;
    let (input, stdout, stderr) = (started.stdin, started.stdout, started.stderr);
    let exchange = async {
        let write = async move {
            if let Some(mut pipe) = input {
                // A tool that exits without reading all of it closes the pipe: not an error here,
                // its output says what happened.
                let _ = pipe.write_all(stdin).await;
                let _ = pipe.shutdown().await;
            }
            Ok::<(), RunError>(())
        };
        let ((), out, err) = tokio::try_join!(write, read_lines_capped(stdout, on_line), read_capped(stderr))?;
        let status = tree.child.wait().await.map_err(|e| RunError::Io(e.to_string()))?;
        Ok::<_, RunError>((status.success(), out, err))
    };
    let (success, out, err) = tokio::time::timeout(timeout, exchange).await.map_err(|_| RunError::TimedOut)??;
    tree.reaped = true;
    let printed = parse::Printed {
        success,
        stdout: String::from_utf8_lossy(&out).into_owned(),
        stderr: String::from_utf8_lossy(&err).into_owned(),
    };
    let extra = after(work.path())?;
    Ok((printed, extra))
}

/// Everything `pipe` prints (at most [`MAX_OUTPUT`]), each line handed to `on_line` as it comes.
async fn read_lines_capped(
    pipe: Option<impl AsyncRead + Unpin>,
    on_line: &mut (dyn FnMut(&str) + Send),
) -> Result<Vec<u8>, RunError> {
    let Some(pipe) = pipe else { return Ok(Vec::new()) };
    let mut reader = tokio::io::BufReader::new(pipe.take(MAX_OUTPUT as u64 + 1));
    let mut all = Vec::new();
    loop {
        let from = all.len();
        let n = reader.read_until(b'\n', &mut all).await.map_err(|e| RunError::Io(e.to_string()))?;
        if n == 0 {
            return Ok(all);
        }
        if all.len() > MAX_OUTPUT {
            return Err(RunError::TooLarge);
        }
        if let Some(line) = all.get(from..) {
            on_line(&String::from_utf8_lossy(line));
        }
    }
}

async fn read_capped(pipe: Option<impl AsyncRead + Unpin>) -> Result<Vec<u8>, RunError> {
    let Some(pipe) = pipe else { return Ok(Vec::new()) };
    let mut buf = Vec::new();
    pipe.take(MAX_OUTPUT as u64 + 1).read_to_end(&mut buf).await.map_err(|e| RunError::Io(e.to_string()))?;
    if buf.len() > MAX_OUTPUT { Err(RunError::TooLarge) } else { Ok(buf) }
}

fn read_bounded(path: &Path) -> Result<Option<String>, RunError> {
    read_bounded_with(path, MAX_OUTPUT as u64)
}

/// A UTF-8 file of at most `max` bytes (`None`: there is none).
fn read_bounded_with(path: &Path, max: u64) -> Result<Option<String>, RunError> {
    use std::io::Read;
    let file = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(RunError::Io(e.to_string())),
    };
    let mut buf = Vec::new();
    file.take(max + 1).read_to_end(&mut buf).map_err(|e| RunError::Io(e.to_string()))?;
    if buf.len() as u64 > max {
        return Err(RunError::TooLarge);
    }
    Ok(Some(String::from_utf8_lossy(&buf).into_owned()))
}

/// The child process; dropped before it was reaped, it ends with its whole tree.
struct Tree {
    child: tokio::process::Child,
    reaped: bool,
}

impl Drop for Tree {
    fn drop(&mut self) {
        if self.reaped {
            return;
        }
        // `id()` is `None` once the child was reaped: its id may then belong to another process.
        #[cfg(any(windows, unix))]
        if let Some(pid) = self.child.id() {
            end_tree(pid);
        }
        let _ = self.child.start_kill();
    }
}

/// `taskkill /PID <pid> /T /F` from System32 (never a `taskkill` found elsewhere on `PATH`).
/// Waits for it (a fraction of a second) so the work folder is free to remove afterwards.
#[cfg(windows)]
fn end_tree(pid: u32) {
    use std::os::windows::process::CommandExt;
    let root = std::env::var_os("SystemRoot").map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from);
    let _ = std::process::Command::new(root.join("System32").join("taskkill.exe"))
        .args(["/PID", &pid.to_string(), "/T", "/F"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .status();
}

/// Ends the process group `pid` leads. The leader was not reaped yet, so the number is still its
/// own. `kill` is the system's program, never one found on `PATH`.
#[cfg(unix)]
fn end_tree(pid: u32) {
    let _ = std::process::Command::new("/bin/kill")
        .args(["-KILL", "--", &format!("-{pid}")])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// The empty folder a tool runs in; removed on drop. A process still closing its handles can
/// hold the folder for a moment: the removal is then retried in the background.
struct Workspace {
    dir: Option<tempfile::TempDir>,
    path: PathBuf,
}

impl Workspace {
    fn new() -> Result<Self, RunError> {
        let dir = tempfile::Builder::new().prefix("vietmail-ai-").tempdir().map_err(|e| RunError::Io(e.to_string()))?;
        let path = dir.path().to_path_buf();
        Ok(Self { dir: Some(dir), path })
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        let Some(dir) = self.dir.take() else { return };
        if dir.close().is_ok() || !self.path.exists() {
            return;
        }
        let path = self.path.clone();
        let _ = std::thread::Builder::new().name("vietmail-ai-cleanup".into()).spawn(move || {
            for _ in 0..50 {
                std::thread::sleep(Duration::from_millis(200));
                if std::fs::remove_dir_all(&path).is_ok() || !path.exists() {
                    return;
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_set_up_picks_the_first_tool_known_to_be_signed_in() {
        let status = |tool, installed: bool, sign_in| ToolStatus {
            tool,
            program: installed.then(|| PathBuf::from("x")),
            sign_in,
            version: None,
            outdated: false,
        };
        let all = [
            status(AiCliTool::Codex, true, SignIn::SignedOut),
            status(AiCliTool::Claude, false, SignIn::SignedIn),
            status(AiCliTool::Gemini, true, SignIn::Unknown),
        ];
        assert_eq!(auto_choice(&all), None, "not installed, signed out and unknown are not picked");
        let all = [
            status(AiCliTool::Gemini, true, SignIn::SignedIn),
            status(AiCliTool::Claude, true, SignIn::SignedIn),
            status(AiCliTool::Codex, true, SignIn::SignedOut),
        ];
        assert_eq!(auto_choice(&all), Some(AiCliTool::Claude));
        // Claude first, then Gemini when new enough, Codex last.
        let mut all = [
            status(AiCliTool::Codex, true, SignIn::SignedIn),
            status(AiCliTool::Gemini, true, SignIn::SignedIn),
            status(AiCliTool::Claude, true, SignIn::SignedOut),
        ];
        assert_eq!(auto_choice(&all), Some(AiCliTool::Gemini));
        all[1].outdated = true;
        assert!(!all[1].usable(), "an old Gemini CLI without the read-only mode is never run");
        assert_eq!(auto_choice(&all), Some(AiCliTool::Codex));
    }

    #[tokio::test]
    async fn bad_requests_never_start_a_process() {
        let cli = AiCli::default();
        assert_eq!(cli.ask(AiCliTool::Codex, "", "   ", AiTask::Test).await, Err(AiCliError::InvalidRequest));
        assert_eq!(cli.ask(AiCliTool::Codex, "--yolo", "ok?", AiTask::Test).await, Err(AiCliError::InvalidRequest));
        let long = "a".repeat(MAX_PROMPT + 1);
        assert_eq!(cli.ask(AiCliTool::Claude, "", &long, AiTask::Test).await, Err(AiCliError::InvalidRequest));
    }

    /// An npm-like shim: a script, with the real work in a grandchild.
    #[cfg(unix)]
    mod unix_shim {
        use std::os::unix::fs::PermissionsExt;

        use super::super::*;

        fn shim(dir: &Path, name: &str, body: &str) -> PathBuf {
            let path = dir.join(name);
            std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            path
        }

        /// Writes the folder it runs in and the id of a grandchild that outlives the test when
        /// nothing ends it.
        fn slow_shim(dir: &Path) -> (PathBuf, PathBuf) {
            let marker = dir.join("marker.txt");
            let temp = dir.join("marker.tmp");
            let body = format!(
                "sleep 60 &\n{{ pwd; echo $!; }} > '{}'\nmv '{}' '{}'\nwait",
                temp.display(),
                temp.display(),
                marker.display()
            );
            (shim(dir, "slow-tool", &body), marker)
        }

        fn alive(pid: &str) -> bool {
            std::process::Command::new("/bin/kill").args(["-0", pid]).stderr(Stdio::null()).status().unwrap().success()
        }

        async fn within_ten_seconds(done: impl Fn() -> bool) -> bool {
            for _ in 0..100 {
                if done() {
                    return true;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            false
        }

        /// The grandchild ended and the work folder is gone.
        async fn ended(marker: &Path) {
            let text = std::fs::read_to_string(marker).unwrap();
            let (work, pid) = text.trim().split_once('\n').unwrap();
            let work = Path::new(work);
            assert!(work.file_name().unwrap().to_string_lossy().starts_with("vietmail-ai-"), "{work:?}");
            assert!(within_ten_seconds(|| !alive(pid)).await, "{pid} still runs: the process tree was not ended");
            assert!(within_ten_seconds(|| !work.exists()).await, "{work:?} still there");
        }

        #[tokio::test(flavor = "multi_thread")]
        async fn the_question_goes_through_stdin_intact_and_the_folder_starts_empty() {
            let bin = tempfile::tempdir().unwrap();
            let echo = shim(bin.path(), "echo-tool", "ls -A\ncat");
            let question = "Câu hỏi & \"trích dẫn\" | $PATH `x` <y>\nDòng hai";
            let (out, ()) = run(&echo, &[], question.as_bytes(), Duration::from_secs(20), |_| Ok(())).await.unwrap();
            assert!(out.success, "{out:?}");
            assert_eq!(out.stdout, question);
        }

        #[tokio::test(flavor = "multi_thread")]
        async fn a_tool_finds_the_interpreter_installed_beside_it() {
            let bin = tempfile::tempdir().unwrap();
            shim(bin.path(), "node", "echo \"node ran $1\"");
            let tool = bin.path().join("npm-tool");
            std::fs::write(&tool, "#!/usr/bin/env node\n").unwrap();
            std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
            let (out, ()) = run(&tool, &[], b"", Duration::from_secs(20), |_| Ok(())).await.unwrap();
            assert!(out.success && out.stdout.starts_with("node ran "), "{out:?}");
        }

        #[test]
        fn a_file_that_may_not_be_run_is_not_a_tool() {
            let bin = tempfile::tempdir().unwrap();
            let tool = shim(bin.path(), "claude", "");
            assert!(runnable(&tool));
            std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o644)).unwrap();
            assert!(!runnable(&tool) && !runnable(bin.path()));
        }

        #[tokio::test(flavor = "multi_thread")]
        async fn a_timeout_ends_the_grandchild_and_removes_the_work_folder() {
            let bin = tempfile::tempdir().unwrap();
            let (slow, marker) = slow_shim(bin.path());
            let result = run(&slow, &[], b"", Duration::from_secs(3), |_| Ok(())).await;
            assert!(matches!(result, Err(RunError::TimedOut)), "{result:?}");
            ended(&marker).await;
        }

        #[tokio::test(flavor = "multi_thread")]
        async fn dropping_the_request_ends_the_grandchild_too() {
            let bin = tempfile::tempdir().unwrap();
            let (slow, marker) = slow_shim(bin.path());
            // The user pressed "Dừng": the caller drops the future.
            let request = run(&slow, &[], b"", Duration::from_secs(120), |_| Ok(()));
            assert!(tokio::time::timeout(Duration::from_secs(3), request).await.is_err());
            ended(&marker).await;
        }

        #[tokio::test(flavor = "multi_thread")]
        async fn output_beyond_the_limit_is_refused() {
            let bin = tempfile::tempdir().unwrap();
            let big = bin.path().join("big.txt");
            std::fs::write(&big, vec![b'x'; MAX_OUTPUT + 10]).unwrap();
            let noisy = shim(bin.path(), "noisy-tool", &format!("cat '{}'", big.display()));
            let result = run(&noisy, &[], b"", Duration::from_secs(20), |_| Ok(())).await;
            assert!(matches!(result, Err(RunError::TooLarge)), "{result:?}");
        }

        #[tokio::test(flavor = "multi_thread")]
        async fn a_spare_waits_for_its_question_and_hands_the_answer_over_line_by_line() {
            let bin = tempfile::tempdir().unwrap();
            let echo = shim(bin.path(), "spare-tool", "exec cat");
            let cli = AiCli::default();
            cli.spawn_spare(AccountId::new(), echo.clone(), "m".into(), Instant::now() + Duration::from_secs(60));
            tokio::time::sleep(Duration::from_millis(1500)).await;
            assert!(cli.take_spare(&echo, "other-model").is_none(), "only a spare for the same model is used");
            let spare = cli.take_spare(&echo, "m").expect("still waiting after 1.5 s");
            let mut lines = Vec::new();
            let mut on_line = |l: &str| lines.push(l.trim().to_owned());
            let (out, ()) =
                finish(spare.started, "một\nhai\n".as_bytes(), Duration::from_secs(5), &mut on_line, |_| Ok(()))
                    .await
                    .unwrap();
            assert!(out.success);
            assert_eq!(lines, ["một", "hai"]);
        }

        #[tokio::test(flavor = "multi_thread")]
        async fn an_unwanted_spare_is_ended_with_its_tree_and_its_folder() {
            let bin = tempfile::tempdir().unwrap();
            let (waiting, marker) = slow_shim(bin.path());
            let cli = AiCli::default();
            cli.spawn_spare(AccountId::new(), waiting.clone(), "m".into(), Instant::now() + Duration::from_secs(3));
            assert!(cli.has_spare());
            assert!(within_ten_seconds(|| marker.exists()).await);
            // No one asked for it again: ended once its idle time is over.
            ended(&marker).await;
            assert!(!cli.has_spare());

            std::fs::remove_file(&marker).unwrap();
            cli.spawn_spare(AccountId::new(), waiting, "m".into(), Instant::now() + Duration::from_secs(60));
            assert!(within_ten_seconds(|| marker.exists()).await);
            // The app closes.
            cli.shutdown();
            assert!(!cli.has_spare());
            ended(&marker).await;
        }
    }

    /// A `.cmd` shim like npm's: the real work runs in a grandchild under `cmd.exe`.
    #[cfg(windows)]
    mod windows_shim {
        use super::super::*;

        fn shim(dir: &Path, name: &str, body: &str) -> PathBuf {
            let path = dir.join(name);
            std::fs::write(&path, format!("@echo off\r\n{body}\r\n")).unwrap();
            path
        }

        /// Waits up to 10 s for `path` to disappear.
        async fn gone(path: &Path) -> bool {
            for _ in 0..50 {
                if !path.exists() {
                    return true;
                }
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
            false
        }

        #[tokio::test(flavor = "multi_thread")]
        async fn the_question_goes_through_stdin_intact_and_the_folder_starts_empty() {
            let bin = tempfile::tempdir().unwrap();
            // `dir /b` lists the work folder (empty: nothing), then stdin is echoed back.
            let echo = shim(bin.path(), "echo-tool.cmd", "dir /b /a\r\nfindstr \"^\"");
            let question = "Câu hỏi & \"trích dẫn\" | %PATH% ^ <x>\nDòng hai";
            let (out, ()) = run(&echo, &[], question.as_bytes(), Duration::from_secs(20), |_| Ok(())).await.unwrap();
            assert!(out.success, "{out:?}");
            assert!(out.stdout.contains("Câu hỏi & \"trích dẫn\" | %PATH% ^ <x>"), "{out:?}");
            assert!(out.stdout.contains("Dòng hai"));
            assert!(!out.stdout.contains("echo-tool"), "the shim's own folder is not the work folder");
        }

        #[tokio::test(flavor = "multi_thread")]
        async fn a_timeout_ends_the_grandchild_and_removes_the_work_folder() {
            let bin = tempfile::tempdir().unwrap();
            // Writes where it runs, then waits in a grandchild (ping.exe) that holds the folder.
            let marker = bin.path().join("cwd.txt");
            let body = format!("cd > \"{}\"\r\nping -n 60 127.0.0.1 > nul", marker.display());
            let slow = shim(bin.path(), "slow-tool.cmd", &body);
            let started = Instant::now();
            let result = run(&slow, &[], b"", Duration::from_secs(3), |_| Ok(())).await;
            assert!(matches!(result, Err(RunError::TimedOut)), "{result:?}");
            assert!(started.elapsed() < Duration::from_secs(15));
            let work = PathBuf::from(std::fs::read_to_string(&marker).unwrap().trim());
            assert!(work.file_name().unwrap().to_string_lossy().starts_with("vietmail-ai-"), "{work:?}");
            // A live ping.exe started in it would keep the folder from being removed.
            assert!(gone(&work).await, "{work:?} still there: the process tree was not ended");
        }

        #[tokio::test(flavor = "multi_thread")]
        async fn dropping_the_request_ends_the_grandchild_too() {
            let bin = tempfile::tempdir().unwrap();
            let marker = bin.path().join("cwd.txt");
            let body = format!("cd > \"{}\"\r\nping -n 60 127.0.0.1 > nul", marker.display());
            let slow = shim(bin.path(), "slow-tool.cmd", &body);
            // The user pressed "Dừng": the caller drops the future.
            let cancelled = tokio::time::timeout(
                Duration::from_secs(3),
                run(&slow, &[], b"", Duration::from_secs(120), |_| Ok(())),
            )
            .await;
            assert!(cancelled.is_err());
            let work = PathBuf::from(std::fs::read_to_string(&marker).unwrap().trim());
            assert!(gone(&work).await, "{work:?} still there: the process tree was not ended");
        }

        #[tokio::test(flavor = "multi_thread")]
        async fn output_beyond_the_limit_is_refused() {
            let bin = tempfile::tempdir().unwrap();
            let big = bin.path().join("big.txt");
            std::fs::write(&big, vec![b'x'; MAX_OUTPUT + 10]).unwrap();
            let noisy = shim(bin.path(), "noisy-tool.cmd", &format!("type \"{}\"", big.display()));
            let result = run(&noisy, &[], b"", Duration::from_secs(20), |_| Ok(())).await;
            assert!(matches!(result, Err(RunError::TooLarge)), "{result:?}");
        }

        fn owner() -> AccountId {
            AccountId::new()
        }

        #[tokio::test(flavor = "multi_thread")]
        async fn a_spare_waits_for_its_question_and_hands_the_answer_over_line_by_line() {
            let bin = tempfile::tempdir().unwrap();
            // Waits on stdin as long as it takes, like Claude Code with stream-json input.
            let echo = shim(bin.path(), "spare-tool.cmd", "findstr \"^\"");
            let cli = AiCli::default();
            cli.spawn_spare(owner(), echo.clone(), "m".into(), Instant::now() + Duration::from_secs(60));
            tokio::time::sleep(Duration::from_millis(1500)).await;
            assert!(cli.take_spare(&echo, "other-model").is_none(), "only a spare for the same model is used");
            let spare = cli.take_spare(&echo, "m").expect("still waiting after 1.5 s");
            assert!(!cli.has_spare());
            let mut lines = Vec::new();
            let mut on_line = |l: &str| lines.push(l.trim().to_owned());
            // The time limit counts from the question, not from the start.
            let (out, ()) =
                finish(spare.started, "một\nhai\n".as_bytes(), Duration::from_secs(1), &mut on_line, |_| Ok(()))
                    .await
                    .unwrap();
            assert!(out.success);
            assert_eq!(lines, ["một", "hai"]);
        }

        #[tokio::test(flavor = "multi_thread")]
        async fn an_unwanted_spare_is_ended_with_its_tree_and_its_folder() {
            let bin = tempfile::tempdir().unwrap();
            let marker = bin.path().join("cwd.txt");
            let body = format!("cd > \"{}\"\r\nping -n 60 127.0.0.1 > nul", marker.display());
            let waiting = shim(bin.path(), "spare-tool.cmd", &body);
            let cli = AiCli::default();
            cli.spawn_spare(owner(), waiting.clone(), "m".into(), Instant::now() + Duration::from_secs(3));
            assert!(cli.has_spare());
            for _ in 0..20 {
                if marker.exists() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            let work = PathBuf::from(std::fs::read_to_string(&marker).unwrap().trim());
            // No one asked for it again: ended once its idle time is over.
            assert!(gone(&work).await, "{work:?} still there: the idle spare was not ended");
            assert!(!cli.has_spare());

            let marker2 = bin.path().join("cwd2.txt");
            let body = format!("cd > \"{}\"\r\nping -n 60 127.0.0.1 > nul", marker2.display());
            let waiting = shim(bin.path(), "spare-tool2.cmd", &body);
            cli.spawn_spare(owner(), waiting, "m".into(), Instant::now() + Duration::from_secs(60));
            for _ in 0..30 {
                if marker2.exists() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            let work = PathBuf::from(std::fs::read_to_string(&marker2).unwrap().trim());
            // The app closes.
            cli.shutdown();
            assert!(!cli.has_spare());
            assert!(gone(&work).await, "{work:?} still there: closing the app left the spare running");
        }
    }
}
