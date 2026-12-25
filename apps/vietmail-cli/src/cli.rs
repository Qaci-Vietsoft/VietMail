//! The commands of `vietmail-cli`, independent of the process (testable in-process).
//!
//! Every answer is one JSON object per line on stdout:
//! - `{"ok": <result>}` on success,
//! - `{"error": <ErrorCode>}` when the engine refuses (exit code 1),
//! - `{"error": {"code": "invalid_request", "message": …}}` for a malformed request (exit code 2),
//! - in `run` mode, `{"event": <DomainEvent>}` lines after each answer.

use std::io::{BufRead, Write};
use std::path::PathBuf;

use serde::Serialize;
use serde_json::{Value, json};
use vietmail_core_types::{AccountId, EmailAddress, ErrorCode, ProviderKind};
use vietmail_engine::{Command, Query, QueryResult, ThreadSort};
use vietmail_host::seed::Seed;
use vietmail_host::{EndpointConfig, Host, HostOptions, NewAccount, NewOAuthAccount, OAuthConfig, ServerConfig, TlsMode};
use zeroize::Zeroizing;

pub const USAGE: &str = "\
vietmail-cli [--data-dir DIR] <command>

  account add --address ADDR --provider stalwart|gmail|outlook|generic_imap [--user USER]
              (--jmap https://host/.well-known/jmap | --imap HOST:PORT[:starttls] --smtp HOST:PORT[:starttls]
               [--sieve HOST:PORT])
              The password (or app password) is read from the first line of stdin.
  account add-oauth --address ADDR --provider PROVIDER [--user USER]
                    (--jmap URL | --imap HOST:PORT[:starttls] --smtp HOST:PORT[:starttls] [--sieve HOST:PORT])
                    --client-id ID --auth-endpoint URL --token-endpoint URL --scopes \"SCOPE ...\"
                    [--redirect-port PORT] [--client-secret-stdin]
              Opens the system browser. The optional desktop client secret is read from stdin.
  account list
  account remove ACCOUNT_ID [--purge]
  demo seed                  create an offline invoice and read-receipt mailbox in an empty store
  exec  COMMAND_JSON | -     one engine Command, e.g. '{\"command\":\"sync_now\",\"account\":\"…\"}'
  query QUERY_JSON | -       one engine Query, e.g. '{\"kind\":\"accounts\"}'
  threads-by-label ACCOUNT_ID LABEL [--sort date_desc|date_asc|sender|subject]
                   [--pinned-first] [--offset N] [--limit N]
  run                        JSON lines on stdin, each a Command or a Query; background sync on
";

/// Exit codes.
pub const EXIT_OK: i32 = 0;
pub const EXIT_REFUSED: i32 = 1;
pub const EXIT_USAGE: i32 = 2;

/// A request the CLI cannot even hand to the engine.
#[derive(Debug)]
struct Invalid(String);

impl Invalid {
    fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

/// Runs one invocation. `options(data_dir, background)` builds the host's ports.
pub async fn run(
    args: &[String],
    options: impl FnOnce(PathBuf, bool) -> HostOptions,
    input: &mut impl BufRead,
    out: &mut impl Write,
) -> i32 {
    let mut args = args.to_vec();
    let data_dir = match take_flag(&mut args, "--data-dir") {
        Ok(dir) => dir.map_or_else(vietmail_host::default_data_dir, PathBuf::from),
        Err(e) => return invalid(out, &e),
    };
    let background = args.first().is_some_and(|a| a == "run");
    if args.is_empty() || matches!(args.first().map(String::as_str), Some("help" | "--help" | "-h")) {
        let _ = out.write_all(USAGE.as_bytes());
        return if args.is_empty() { EXIT_USAGE } else { EXIT_OK };
    }
    if args.first().is_some_and(|arg| arg == "demo") {
        return demo(&data_dir, args.get(1..).unwrap_or_default(), out);
    }
    let host = match Host::open(options(data_dir, background)).await {
        Ok(h) => h,
        Err(e) => return refused(out, &e),
    };
    for (account, error) in host.attach_errors() {
        // Not fatal: the account stays usable offline.
        let _ = writeln!(std::io::stderr(), "{}", json!({"warning": {"account": account, "error": error}}));
    }
    let outcome = match args.first().map(String::as_str) {
        Some("account") => account(&host, args.get(1..).unwrap_or_default(), input).await,
        Some("exec") => match request_arg(args.get(1), input) {
            Ok(text) => match parse::<Command>(&text) {
                Ok(c) => Ok(host.engine().execute(c).await.map(|r| to_value(&r))),
                Err(e) => Err(e),
            },
            Err(e) => Err(e),
        },
        Some("query") => match request_arg(args.get(1), input) {
            Ok(text) => match parse::<Query>(&text) {
                Ok(q) => Ok(host.engine().query(q).await.map(|r| to_value(&r))),
                Err(e) => Err(e),
            },
            Err(e) => Err(e),
        },
        Some("threads-by-label") => match label_query(args.split_off(1)) {
            Ok(q) => Ok(host.engine().query(q).await.map(|r| to_value(&r))),
            Err(e) => Err(e),
        },
        Some("run") => return session(&host, input, out).await,
        Some(other) => Err(Invalid::new(format!("unknown command `{other}`"))),
        None => Err(Invalid::new("no command")),
    };
    match outcome {
        Ok(Ok(value)) => answer(out, &json!({"ok": value}), EXIT_OK),
        Ok(Err(e)) => refused(out, &e),
        Err(e) => invalid(out, &e),
    }
}

fn label_query(mut args: Vec<String>) -> Result<Query, Invalid> {
    let sort = take_flag(&mut args, "--sort")?
        .map(|value| serde_json::from_value::<ThreadSort>(Value::String(value)).map_err(|e| Invalid::new(e.to_string())))
        .transpose()?
        .unwrap_or_default();
    let mut number = |flag, default| {
        take_flag(&mut args, flag)?.map_or(Ok(default), |value| {
            value.parse::<usize>().map_err(|_| Invalid::new(format!("{flag} must be a non-negative integer")))
        })
    };
    let offset = number("--offset", 0)?;
    let limit = number("--limit", 50)?;
    let pinned_first = if let Some(i) = args.iter().position(|arg| arg == "--pinned-first") {
        args.remove(i);
        true
    } else {
        false
    };
    let [account, label] = args.as_slice() else {
        return Err(Invalid::new("expected threads-by-label ACCOUNT_ID LABEL"));
    };
    let account = account.parse().map_err(|_| Invalid::new("invalid account id"))?;
    Ok(Query::ThreadsByLabel {
        account, label: label.clone(), sort, pinned_first, page: vietmail_ports::Page { offset, limit },
    })
}

fn demo(data_dir: &std::path::Path, args: &[String], out: &mut impl Write) -> i32 {
    if args != ["seed"] {
        return invalid(out, &Invalid::new("demo seed"));
    }
    match Seed::open(data_dir).and_then(|seed| seed.demo_mailbox()) {
        Ok(Some(mailbox)) => answer(out, &json!({"ok": {
            "account": mailbox.account, "inbox": mailbox.inbox, "invoice": mailbox.invoice, "read_receipt": mailbox.read_receipt,
        }}), EXIT_OK),
        Ok(None) => invalid(out, &Invalid::new("demo seed requires a data directory without accounts")),
        Err(error) => refused(out, &error),
    }
}

/// `run`: one request per line until end of input; events follow each answer.
async fn session(host: &Host, input: &mut impl BufRead, out: &mut impl Write) -> i32 {
    let mut events = host.engine().subscribe();
    let mut line = String::new();
    loop {
        line.clear();
        match input.read_line(&mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        let text = line.trim();
        if text.is_empty() {
            continue;
        }
        let reply = match dispatch(host, text).await {
            Ok(Ok(value)) => json!({"ok": value}),
            Ok(Err(e)) => json!({"error": e}),
            Err(e) => invalid_value(&e),
        };
        let _ = writeln!(out, "{reply}");
        while let Ok(event) = events.try_recv() {
            let _ = writeln!(out, "{}", json!({"event": event}));
        }
        let _ = out.flush();
    }
    EXIT_OK
}

/// A line of `run`: a Command (`"command"` tag) or a Query (`"kind"` tag).
async fn dispatch(host: &Host, text: &str) -> Result<Result<Value, ErrorCode>, Invalid> {
    let value: Value = serde_json::from_str(text).map_err(|e| Invalid::new(e.to_string()))?;
    if value.get("command").is_some() {
        let c: Command = serde_json::from_value(value).map_err(|e| Invalid::new(e.to_string()))?;
        Ok(host.engine().execute(c).await.map(|r| to_value(&r)))
    } else if value.get("kind").is_some() {
        let q: Query = serde_json::from_value(value).map_err(|e| Invalid::new(e.to_string()))?;
        Ok(host.engine().query(q).await.map(|r| to_value(&r)))
    } else {
        Err(Invalid::new("expected a Command (\"command\": …) or a Query (\"kind\": …)"))
    }
}

async fn account(host: &Host, args: &[String], input: &mut impl BufRead) -> Result<Result<Value, ErrorCode>, Invalid> {
    let mut args = args.to_vec();
    match args.first().map(String::as_str) {
        Some("list") => {
            let accounts = match host.engine().query(Query::Accounts).await {
                Ok(QueryResult::Accounts { accounts }) => accounts,
                Ok(_) => Vec::new(),
                Err(e) => return Ok(Err(e)),
            };
            let servers = match host.servers() {
                Ok(s) => s,
                Err(e) => return Ok(Err(e)),
            };
            let oauth = match host.oauth_configs() {
                Ok(configs) => configs,
                Err(e) => return Ok(Err(e)),
            };
            let value = if oauth.is_empty() {
                json!({"accounts": accounts, "servers": servers})
            } else {
                json!({"accounts": accounts, "servers": servers, "oauth": oauth})
            };
            Ok(Ok(value))
        }
        Some("remove") => {
            let purge = args.iter().any(|a| a == "--purge");
            let id: AccountId = args
                .get(1)
                .ok_or_else(|| Invalid::new("account remove ACCOUNT_ID"))?
                .parse()
                .map_err(|_| Invalid::new("not an account id"))?;
            Ok(host.remove_account(id, purge).await.map(|()| json!({"removed": id})))
        }
        Some("add") => {
            args.remove(0);
            let new = new_account(&mut args, input)?;
            Ok(host.add_account(new).await.map(|r| to_value(&r)))
        }
        Some("add-oauth") => {
            args.remove(0);
            let new = new_oauth_account(&mut args, input)?;
            Ok(add_oauth(host, new).await)
        }
        _ => Err(Invalid::new("account add|add-oauth|list|remove")),
    }
}

fn new_account(args: &mut Vec<String>, input: &mut impl BufRead) -> Result<NewAccount, Invalid> {
    let (address, provider, server) = account_server(args)?;
    no_extra_args(args)?;
    let password = read_secret(input, "password")?;
    Ok(NewAccount { address, provider, server, password })
}

fn new_oauth_account(args: &mut Vec<String>, input: &mut impl BufRead) -> Result<NewOAuthAccount, Invalid> {
    let (address, provider, server) = account_server(args)?;
    let oauth = OAuthConfig {
        client_id: required_flag(args, "--client-id")?,
        auth_endpoint: required_flag(args, "--auth-endpoint")?,
        token_endpoint: required_flag(args, "--token-endpoint")?,
        scopes: required_flag(args, "--scopes")?.split_whitespace().map(str::to_owned).collect(),
        redirect_port: take_flag(args, "--redirect-port")?.map(|port| {
            port.parse::<u16>().ok().filter(|&n| n > 0).ok_or_else(|| Invalid::new("--redirect-port requires a nonzero TCP port"))
        }).transpose()?,
    };
    let secret_flag = args.iter().position(|arg| arg == "--client-secret-stdin");
    if let Some(index) = secret_flag {
        args.remove(index);
    }
    no_extra_args(args)?;
    let client_secret = secret_flag.map(|_| read_secret(input, "desktop client secret")).transpose()?;
    Ok(NewOAuthAccount { address, provider, server, oauth, client_secret })
}

#[cfg(any(windows, target_os = "macos"))]
async fn add_oauth(host: &Host, new: NewOAuthAccount) -> Result<Value, ErrorCode> {
    host.add_account_oauth(new, &vietmail_platform_win::browser::SystemBrowser).await.map(|record| to_value(&record))
}

#[cfg(not(any(windows, target_os = "macos")))]
async fn add_oauth(_: &Host, _: NewOAuthAccount) -> Result<Value, ErrorCode> {
    Err(ErrorCode::PlatformFailure { service: vietmail_core_types::PlatformService::Browser })
}

fn account_server(args: &mut Vec<String>) -> Result<(EmailAddress, ProviderKind, ServerConfig), Invalid> {
    let address = take_flag(args, "--address")?.ok_or_else(|| Invalid::new("--address is required"))?;
    let provider: ProviderKind = serde_json::from_value(Value::String(
        take_flag(args, "--provider")?.ok_or_else(|| Invalid::new("--provider is required"))?,
    ))
    .map_err(|_| Invalid::new("--provider: stalwart, gmail, outlook or generic_imap"))?;
    let user = take_flag(args, "--user")?.unwrap_or_else(|| address.clone());
    let server = match take_flag(args, "--jmap")? {
        Some(session_url) => ServerConfig::Jmap { session_url, user },
        None => ServerConfig::Imap {
            imap: endpoint(&take_flag(args, "--imap")?.ok_or_else(|| Invalid::new("--jmap or --imap is required"))?)?,
            smtp: endpoint(&take_flag(args, "--smtp")?.ok_or_else(|| Invalid::new("--smtp is required"))?)?,
            managesieve: take_flag(args, "--sieve")?.as_deref().map(endpoint).transpose()?,
            user,
        },
    };
    Ok((EmailAddress::new(address), provider, server))
}

fn required_flag(args: &mut Vec<String>, name: &str) -> Result<String, Invalid> {
    take_flag(args, name)?.ok_or_else(|| Invalid::new(format!("{name} is required")))
}

fn no_extra_args(args: &[String]) -> Result<(), Invalid> {
    if let Some(extra) = args.first() {
        return Err(Invalid::new(format!("unexpected argument `{extra}`")));
    }
    Ok(())
}

fn read_secret(input: &mut impl BufRead, name: &str) -> Result<Zeroizing<String>, Invalid> {
    let mut line = Zeroizing::new(String::new());
    input.read_line(&mut line).map_err(|_| Invalid::new(format!("could not read the {name} from stdin")))?;
    let value = Zeroizing::new(line.trim_end_matches(['\r', '\n']).to_owned());
    if value.is_empty() {
        return Err(Invalid::new(format!("the {name} is read from the first line of stdin")));
    }
    Ok(value)
}

/// `host:port` or `host:port:starttls` (`:tls` is the default).
fn endpoint(spec: &str) -> Result<EndpointConfig, Invalid> {
    let bad = || Invalid::new(format!("`{spec}`: expected HOST:PORT[:starttls]"));
    let mut parts = spec.split(':');
    let host = parts.next().filter(|h| !h.is_empty()).ok_or_else(bad)?.to_owned();
    let port = parts.next().and_then(|p| p.parse().ok()).ok_or_else(bad)?;
    let tls = match parts.next() {
        None | Some("tls") => TlsMode::Tls,
        Some("starttls") => TlsMode::Starttls,
        Some(_) => return Err(bad()),
    };
    if parts.next().is_some() {
        return Err(bad());
    }
    Ok(EndpointConfig { host, port, tls })
}

/// Removes `--name VALUE` from `args`.
fn take_flag(args: &mut Vec<String>, name: &str) -> Result<Option<String>, Invalid> {
    let Some(at) = args.iter().position(|a| a == name) else { return Ok(None) };
    if at + 1 >= args.len() {
        return Err(Invalid::new(format!("{name} needs a value")));
    }
    let value = args.remove(at + 1);
    args.remove(at);
    Ok(Some(value))
}

/// The JSON argument, or stdin when it is `-`.
fn request_arg(arg: Option<&String>, input: &mut impl BufRead) -> Result<String, Invalid> {
    match arg.map(String::as_str) {
        Some("-") => {
            let mut text = String::new();
            std::io::Read::read_to_string(input, &mut text).map_err(|e| Invalid::new(e.to_string()))?;
            Ok(text)
        }
        Some(text) => Ok(text.to_owned()),
        None => Err(Invalid::new("expected a JSON argument or `-`")),
    }
}

fn parse<T: serde::de::DeserializeOwned>(text: &str) -> Result<T, Invalid> {
    serde_json::from_str(text).map_err(|e| Invalid::new(e.to_string()))
}

fn to_value(v: &impl Serialize) -> Value {
    serde_json::to_value(v).unwrap_or(Value::Null)
}

fn invalid_value(e: &Invalid) -> Value {
    json!({"error": {"code": "invalid_request", "message": e.0}})
}

fn invalid(out: &mut impl Write, e: &Invalid) -> i32 {
    answer(out, &invalid_value(e), EXIT_USAGE)
}

fn refused(out: &mut impl Write, e: &ErrorCode) -> i32 {
    answer(out, &json!({"error": e}), EXIT_REFUSED)
}

fn answer(out: &mut impl Write, value: &Value, code: i32) -> i32 {
    let _ = writeln!(out, "{value}");
    let _ = out.flush();
    code
}
