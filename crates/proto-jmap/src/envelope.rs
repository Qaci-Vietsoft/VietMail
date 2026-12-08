//! The JMAP request/response envelope (RFC 8620 §3) and method-level errors.

use serde_json::{Map, Value, json};
use vietmail_core_types::{EntityKind, ErrorCode, LimitKind, Protocol};

use crate::ERR;
use crate::session::{CORE, MAIL, SIEVE, SUBMISSION};

/// A request under construction.
#[derive(Debug, Clone, Default)]
pub struct Request {
    using: Vec<&'static str>,
    calls: Vec<Value>,
}

impl Request {
    /// A request using core + mail (+ submission and sieve when asked).
    #[must_use]
    pub fn new(submission: bool, sieve: bool) -> Self {
        let mut using = vec![CORE, MAIL];
        if submission {
            using.push(SUBMISSION);
        }
        if sieve {
            using.push(SIEVE);
        }
        Self { using, calls: Vec::new() }
    }

    /// Adds a method call; returns its call id (`c0`, `c1`…).
    pub fn call(&mut self, method: &str, args: Value) -> String {
        let id = format!("c{}", self.calls.len());
        self.calls.push(json!([method, args, id]));
        id
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.calls.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.calls.is_empty()
    }

    /// The JSON body.
    #[must_use]
    pub fn to_json(&self) -> Value {
        json!({ "using": self.using, "methodCalls": self.calls })
    }

    /// The JSON body as bytes.
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        self.to_json().to_string().into_bytes()
    }
}

/// A back-reference to a previous call's result (RFC 8620 §3.7).
#[must_use]
pub fn result_ref(call_id: &str, method: &str, path: &str) -> Value {
    json!({ "resultOf": call_id, "name": method, "path": path })
}

/// A method-level error (`["error", {"type": ...}, id]`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MethodError {
    pub kind: String,
}

impl MethodError {
    /// The client-facing code for errors with no dedicated handling.
    #[must_use]
    pub fn to_error_code(&self) -> ErrorCode {
        match self.kind.as_str() {
            "serverUnavailable" | "serverPartialFail" | "rateLimit" => {
                ErrorCode::ServerTemporarilyUnavailable { protocol: Protocol::Jmap }
            }
            "requestTooLarge" | "tooLarge" | "overQuota" => ErrorCode::LimitExceeded { limit: LimitKind::MessageSize },
            "accountNotFound" => ErrorCode::NotFound { entity: EntityKind::Account },
            _ => ErrorCode::ServerRejected { protocol: Protocol::Jmap },
        }
    }
}

/// One method response.
#[derive(Debug, Clone, PartialEq)]
pub struct MethodResponse {
    pub name: String,
    pub args: Value,
    pub call_id: String,
}

/// A parsed response.
#[derive(Debug, Clone, PartialEq)]
pub struct Response {
    pub responses: Vec<MethodResponse>,
    pub session_state: Option<String>,
}

impl Response {
    /// Parses a response body.
    ///
    /// # Errors
    /// `protocol_violation { jmap }` when malformed.
    pub fn parse(bytes: &[u8]) -> Result<Self, ErrorCode> {
        let v: Value = serde_json::from_slice(bytes).map_err(|_| ERR)?;
        let list = v.get("methodResponses").and_then(Value::as_array).ok_or(ERR)?;
        let mut responses = Vec::with_capacity(list.len());
        for item in list {
            let triple = item.as_array().filter(|a| a.len() == 3).ok_or(ERR)?;
            let name = triple.first().and_then(Value::as_str).ok_or(ERR)?.to_owned();
            let args = triple.get(1).filter(|a| a.is_object()).ok_or(ERR)?.clone();
            let call_id = triple.get(2).and_then(Value::as_str).ok_or(ERR)?.to_owned();
            responses.push(MethodResponse { name, args, call_id });
        }
        let session_state = v.get("sessionState").and_then(Value::as_str).map(str::to_owned);
        Ok(Self { responses, session_state })
    }

    /// The response to `call_id` named `method`, or its method error.
    ///
    /// # Errors
    /// `protocol_violation` when absent or answered by an unexpected method.
    pub fn get(&self, call_id: &str, method: &str) -> Result<Result<&Map<String, Value>, MethodError>, ErrorCode> {
        let r = self.responses.iter().find(|r| r.call_id == call_id).ok_or(ERR)?;
        let args = r.args.as_object().ok_or(ERR)?;
        if r.name == "error" {
            let kind = args.get("type").and_then(Value::as_str).unwrap_or("unknown").to_owned();
            return Ok(Err(MethodError { kind }));
        }
        if r.name != method {
            return Err(ERR);
        }
        Ok(Ok(args))
    }

    /// Like [`Response::get`], mapping a method error to its generic code.
    ///
    /// # Errors
    /// See [`Response::get`] and [`MethodError::to_error_code`].
    pub fn expect(&self, call_id: &str, method: &str) -> Result<&Map<String, Value>, ErrorCode> {
        self.get(call_id, method)?.map_err(|e| e.to_error_code())
    }
}

/// A request-level problem (RFC 7807 body of an HTTP 4xx/5xx), mapped to a code.
#[must_use]
pub fn request_problem(status: u16, body: &[u8]) -> ErrorCode {
    let kind = serde_json::from_slice::<Value>(body)
        .ok()
        .and_then(|v| v.get("type").and_then(Value::as_str).map(str::to_owned))
        .unwrap_or_default();
    if kind.ends_with(":limit") || status == 413 {
        ErrorCode::LimitExceeded { limit: LimitKind::MessageSize }
    } else if status >= 500 || status == 429 {
        ErrorCode::ServerTemporarilyUnavailable { protocol: Protocol::Jmap }
    } else {
        ErrorCode::ServerRejected { protocol: Protocol::Jmap }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_and_parses_envelopes() {
        let mut r = Request::new(true, false);
        let id = r.call("Mailbox/get", json!({"accountId": "a1"}));
        assert_eq!(id, "c0");
        assert_eq!(
            r.to_json(),
            json!({"using": [CORE, MAIL, SUBMISSION], "methodCalls": [["Mailbox/get", {"accountId": "a1"}, "c0"]]})
        );
        let resp = Response::parse(
            br#"{"methodResponses":[["Mailbox/get",{"list":[]},"c0"],["error",{"type":"stateMismatch"},"c1"]],"sessionState":"x"}"#,
        )
        .unwrap();
        assert!(resp.expect("c0", "Mailbox/get").is_ok());
        assert_eq!(resp.get("c1", "Email/set").unwrap(), Err(MethodError { kind: "stateMismatch".into() }));
        assert!(resp.get("c0", "Email/get").is_err());
        assert!(resp.get("c9", "Email/get").is_err());
    }

    #[test]
    fn malformed_bodies_are_protocol_violations() {
        for bad in [&b"{"[..], b"{}", br#"{"methodResponses":[["a",1,"c"]]}"#, br#"{"methodResponses":[["a",{}]]}"#] {
            assert_eq!(Response::parse(bad), Err(ERR));
        }
        assert_eq!(request_problem(503, b""), ErrorCode::ServerTemporarilyUnavailable { protocol: Protocol::Jmap });
        assert_eq!(
            request_problem(400, br#"{"type":"urn:ietf:params:jmap:error:limit"}"#),
            ErrorCode::LimitExceeded { limit: LimitKind::MessageSize }
        );
    }
}
