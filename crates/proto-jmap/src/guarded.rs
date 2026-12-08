//! Guarded `Email/set` for shared-mailbox workflow keywords: a real conflict on the target is
//! reported, a state bump caused by *other* messages is retried silently (shared-mailbox spec,
//! "Precision Conflict Control").
//!
//! Flow: `Email/set` with `ifInState` → on `stateMismatch`, `Email/changes(sinceState)` (paged
//! until complete) → target in `created`/`updated`/`destroyed` ⇒ [`GuardStep::Conflict`];
//! otherwise retry with the new state, at most [`MAX_RETRIES`] times.

use serde_json::{Map, Value};
use vietmail_core_types::{ErrorCode, Protocol};

use crate::envelope::{Request, Response};
use crate::mail::{self, SetItem};

/// Silent retries after a state mismatch that did not touch the target.
pub const MAX_RETRIES: u8 = 3;
/// `maxChanges` per `Email/changes` page.
const CHANGES_PAGE: usize = 500;

/// What to do next.
#[derive(Debug, Clone)]
pub enum GuardStep {
    /// Send this request and feed its response to [`GuardedUpdate::on_response`].
    Send(Request),
    /// Applied; the new account state when the server returned it.
    Done { new_state: Option<String> },
    /// The target itself changed meanwhile: reload it and raise `ConflictDetected`. Nothing was
    /// written.
    Conflict,
    /// The target no longer exists.
    Gone,
    Failed(ErrorCode),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Waiting {
    Set,
    Changes,
}

/// One guarded update in progress.
#[derive(Debug, Clone)]
pub struct GuardedUpdate {
    account: String,
    target: String,
    patch: Map<String, Value>,
    state: String,
    retries: u8,
    waiting: Waiting,
}

impl GuardedUpdate {
    /// Starts the flow from the state the client last saw.
    ///
    /// # Errors
    /// `invalid_input` when the target id is malformed.
    pub fn start(account: &str, target: &str, patch: Map<String, Value>, known_state: &str) -> Result<(Self, GuardStep), ErrorCode> {
        let me = Self {
            account: account.to_owned(),
            target: target.to_owned(),
            patch,
            state: known_state.to_owned(),
            retries: 0,
            waiting: Waiting::Set,
        };
        let step = GuardStep::Send(me.set_request()?);
        Ok((me, step))
    }

    /// How many silent retries happened so far.
    #[must_use]
    pub const fn retries(&self) -> u8 {
        self.retries
    }

    fn set_request(&self) -> Result<Request, ErrorCode> {
        let mut r = Request::new(false, false);
        r.call("Email/set", mail::email_update(&self.account, &self.target, self.patch.clone(), Some(&self.state))?);
        Ok(r)
    }

    fn changes_request(&self, since: &str) -> Request {
        let mut r = Request::new(false, false);
        r.call("Email/changes", mail::email_changes(&self.account, since, CHANGES_PAGE));
        r
    }

    /// Feeds the response to the request of the previous [`GuardStep::Send`].
    pub fn on_response(&mut self, resp: &Response) -> GuardStep {
        match self.step(resp) {
            Ok(s) => s,
            Err(e) => GuardStep::Failed(e),
        }
    }

    fn step(&mut self, resp: &Response) -> Result<GuardStep, ErrorCode> {
        match self.waiting {
            Waiting::Set => match resp.get("c0", "Email/set")? {
                Err(e) if e.kind == "stateMismatch" => {
                    self.waiting = Waiting::Changes;
                    Ok(GuardStep::Send(self.changes_request(&self.state)))
                }
                Err(e) => Err(e.to_error_code()),
                Ok(args) => Ok(match mail::parse_set_item(args, &self.target, false)? {
                    SetItem::Done => {
                        GuardStep::Done { new_state: args.get("newState").and_then(Value::as_str).map(str::to_owned) }
                    }
                    SetItem::NotFound => GuardStep::Gone,
                    SetItem::Refused(_) => GuardStep::Failed(ErrorCode::ServerRejected { protocol: Protocol::Jmap }),
                }),
            },
            Waiting::Changes => {
                let args = match resp.get("c0", "Email/changes")? {
                    // The server cannot say what changed: assume the worst, never overwrite.
                    Err(e) if e.kind == "cannotCalculateChanges" => return Ok(GuardStep::Conflict),
                    Err(e) => return Err(e.to_error_code()),
                    Ok(a) => a,
                };
                let changes = mail::parse_changes(args)?;
                if changes.touches(&self.target) {
                    return Ok(GuardStep::Conflict);
                }
                if changes.has_more {
                    return Ok(GuardStep::Send(self.changes_request(&changes.new_state)));
                }
                self.retries += 1;
                if self.retries > MAX_RETRIES {
                    return Err(ErrorCode::ServerTemporarilyUnavailable { protocol: Protocol::Jmap });
                }
                self.state = changes.new_state;
                self.waiting = Waiting::Set;
                Ok(GuardStep::Send(self.set_request()?))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use vietmail_core_types::Keyword;

    fn resp(v: Value) -> Response {
        Response::parse(v.to_string().as_bytes()).unwrap()
    }

    fn bob_takes_e1() -> (GuardedUpdate, GuardStep) {
        let patch = mail::keyword_patch(
            &[Keyword::new("vm-assignee-bob").unwrap()],
            &[Keyword::new("vm-assignee-alice").unwrap()],
        );
        GuardedUpdate::start("s9", "E1", patch, "S1").unwrap()
    }

    fn sent_json(step: &GuardStep) -> Value {
        let GuardStep::Send(r) = step else { panic!("{step:?}") };
        r.to_json()
    }

    /// shared-mailbox › Thư khác thay đổi trong hộp thư chung không gây xung đột giả.
    #[test]
    fn unrelated_change_is_retried_silently() {
        let (mut flow, first) = bob_takes_e1();
        assert_eq!(sent_json(&first)["methodCalls"][0][1]["ifInState"], "S1");
        let step = flow.on_response(&resp(json!({"methodResponses": [["error", {"type": "stateMismatch"}, "c0"]]})));
        assert_eq!(sent_json(&step)["methodCalls"][0][1]["sinceState"], "S1");
        // E2 arrived: state S2, E1 untouched.
        let step = flow.on_response(&resp(json!({"methodResponses": [["Email/changes",
            {"oldState": "S1", "newState": "S2", "hasMoreChanges": false, "created": ["E2"], "updated": [], "destroyed": []}, "c0"]]})));
        assert_eq!(sent_json(&step)["methodCalls"][0][1]["ifInState"], "S2");
        let step = flow.on_response(&resp(json!({"methodResponses": [["Email/set",
            {"oldState": "S2", "newState": "S3", "updated": {"E1": null}}, "c0"]]})));
        assert!(matches!(step, GuardStep::Done { new_state: Some(s) } if s == "S3"));
        assert_eq!(flow.retries(), 1);
    }

    /// shared-mailbox › Hai thành viên cùng cập nhật trạng thái cùng một email (JMAP part).
    #[test]
    fn change_to_the_target_is_a_real_conflict() {
        let (mut flow, _) = bob_takes_e1();
        flow.on_response(&resp(json!({"methodResponses": [["error", {"type": "stateMismatch"}, "c0"]]})));
        // Paged changes: first page unrelated, second page holds Alice's update of E1.
        let step = flow.on_response(&resp(json!({"methodResponses": [["Email/changes",
            {"oldState": "S1", "newState": "S1b", "hasMoreChanges": true, "created": ["E7"], "updated": [], "destroyed": []}, "c0"]]})));
        assert_eq!(sent_json(&step)["methodCalls"][0][1]["sinceState"], "S1b");
        let step = flow.on_response(&resp(json!({"methodResponses": [["Email/changes",
            {"oldState": "S1b", "newState": "S2", "hasMoreChanges": false, "created": [], "updated": ["E1"], "destroyed": []}, "c0"]]})));
        assert!(matches!(step, GuardStep::Conflict));
    }

    #[test]
    fn retries_are_bounded_and_gone_targets_reported() {
        let (mut flow, _) = bob_takes_e1();
        let mismatch = resp(json!({"methodResponses": [["error", {"type": "stateMismatch"}, "c0"]]}));
        let unrelated = resp(json!({"methodResponses": [["Email/changes",
            {"oldState": "a", "newState": "b", "hasMoreChanges": false, "created": [], "updated": ["E9"], "destroyed": []}, "c0"]]}));
        let mut last = GuardStep::Conflict;
        for _ in 0..=MAX_RETRIES {
            flow.on_response(&mismatch);
            last = flow.on_response(&unrelated);
        }
        assert!(matches!(last, GuardStep::Failed(ErrorCode::ServerTemporarilyUnavailable { .. })));

        let (mut flow, _) = bob_takes_e1();
        let step = flow.on_response(&resp(json!({"methodResponses": [["Email/set",
            {"oldState": "S1", "newState": "S1", "notUpdated": {"E1": {"type": "notFound"}}}, "c0"]]})));
        assert!(matches!(step, GuardStep::Gone));

        let (mut flow, _) = bob_takes_e1();
        flow.on_response(&mismatch);
        let step = flow.on_response(&resp(json!({"methodResponses": [["error", {"type": "cannotCalculateChanges"}, "c0"]]})));
        assert!(matches!(step, GuardStep::Conflict));
    }
}
