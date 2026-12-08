//! JMAP push: the EventSource stream (RFC 8620 §7.3) and the WebSocket subprotocol messages
//! (RFC 8887). Both deliver `StateChange` objects telling which data types changed per account.

use std::collections::BTreeMap;

use serde_json::{Value, json};
use vietmail_core_types::{ErrorCode, LimitKind};

use crate::ERR;
use crate::envelope::{Request, Response};

/// Longest SSE line or event payload accepted.
const MAX_EVENT: usize = 1 << 20;

/// `{accountId: {TypeName: newState}}`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StateChange {
    pub changed: BTreeMap<String, BTreeMap<String, String>>,
}

impl StateChange {
    /// # Errors
    /// `protocol_violation` when malformed.
    pub fn from_json(v: &Value) -> Result<Self, ErrorCode> {
        if v.get("@type").and_then(Value::as_str) != Some("StateChange") {
            return Err(ERR);
        }
        let changed = v.get("changed").and_then(Value::as_object).ok_or(ERR)?;
        let mut out = BTreeMap::new();
        for (account, types) in changed {
            let types = types.as_object().ok_or(ERR)?;
            let mut m = BTreeMap::new();
            for (t, state) in types {
                m.insert(t.clone(), state.as_str().ok_or(ERR)?.to_owned());
            }
            out.insert(account.clone(), m);
        }
        Ok(Self { changed: out })
    }

    /// Whether mail data of `account` changed.
    #[must_use]
    pub fn touches_mail(&self, account: &str) -> bool {
        self.changed.get(account).is_some_and(|t| t.keys().any(|k| k == "Email" || k == "Mailbox" || k == "EmailSubmission"))
    }
}

/// One server-sent event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PushEvent {
    State(StateChange),
    /// `ping` keep-alive.
    Ping,
}

/// Incremental `text/event-stream` parser.
#[derive(Debug, Default)]
pub struct EventSourceParser {
    buf: Vec<u8>,
    event: String,
    data: String,
}

impl EventSourceParser {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Feeds stream bytes; returns the events completed by them.
    ///
    /// # Errors
    /// `limit_exceeded` on an oversized line/event, `protocol_violation` on a malformed `state`.
    pub fn push(&mut self, bytes: &[u8]) -> Result<Vec<PushEvent>, ErrorCode> {
        self.buf.extend_from_slice(bytes);
        let mut out = Vec::new();
        while let Some(eol) = self.buf.iter().position(|&b| b == b'\n') {
            let raw: Vec<u8> = self.buf.drain(..=eol).collect();
            let line = raw.strip_suffix(b"\n").unwrap_or(&raw);
            let line = String::from_utf8_lossy(line.strip_suffix(b"\r").unwrap_or(line)).into_owned();
            if line.is_empty() {
                if let Some(ev) = self.dispatch()? {
                    out.push(ev);
                }
                continue;
            }
            if line.starts_with(':') {
                continue; // comment
            }
            let (field, value) = line.split_once(':').map_or((line.as_str(), ""), |(f, v)| (f, v.strip_prefix(' ').unwrap_or(v)));
            match field {
                "event" => value.clone_into(&mut self.event),
                "data" => {
                    if !self.data.is_empty() {
                        self.data.push('\n');
                    }
                    self.data.push_str(value);
                }
                _ => {} // id, retry: not needed
            }
            if self.data.len() > MAX_EVENT {
                return Err(ErrorCode::LimitExceeded { limit: LimitKind::ServerResponse });
            }
        }
        if self.buf.len() > MAX_EVENT {
            return Err(ErrorCode::LimitExceeded { limit: LimitKind::ServerResponse });
        }
        Ok(out)
    }

    fn dispatch(&mut self) -> Result<Option<PushEvent>, ErrorCode> {
        let event = std::mem::take(&mut self.event);
        let data = std::mem::take(&mut self.data);
        match event.as_str() {
            "ping" => Ok(Some(PushEvent::Ping)),
            "state" | "" if !data.is_empty() => {
                let v: Value = serde_json::from_str(&data).map_err(|_| ERR)?;
                Ok(Some(PushEvent::State(StateChange::from_json(&v)?)))
            }
            _ => Ok(None),
        }
    }
}

/// A WebSocket (RFC 8887) message from the server.
#[derive(Debug, Clone, PartialEq)]
pub enum WsMessage {
    Response { request_id: Option<String>, response: Response },
    StateChange(StateChange),
    RequestError { request_id: Option<String> },
}

/// The client message enabling push over the socket.
#[must_use]
pub fn ws_push_enable(push_state: Option<&str>) -> String {
    json!({ "@type": "WebSocketPushEnable", "dataTypes": ["Email", "Mailbox", "EmailSubmission"], "pushState": push_state })
        .to_string()
}

/// A request sent over the socket.
#[must_use]
pub fn ws_request(request: &Request, id: &str) -> String {
    let mut v = request.to_json();
    if let Some(o) = v.as_object_mut() {
        o.insert("@type".into(), json!("Request"));
        o.insert("id".into(), json!(id));
    }
    v.to_string()
}

/// Parses a server text frame.
///
/// # Errors
/// `protocol_violation` when malformed; `limit_exceeded` when oversized.
pub fn parse_ws_message(text: &str) -> Result<WsMessage, ErrorCode> {
    if text.len() > 16 * MAX_EVENT {
        return Err(ErrorCode::LimitExceeded { limit: LimitKind::ServerResponse });
    }
    let v: Value = serde_json::from_str(text).map_err(|_| ERR)?;
    let request_id = v.get("requestId").and_then(Value::as_str).map(str::to_owned);
    match v.get("@type").and_then(Value::as_str) {
        Some("Response") => Ok(WsMessage::Response { request_id, response: Response::parse(text.as_bytes())? }),
        Some("StateChange") => Ok(WsMessage::StateChange(StateChange::from_json(&v)?)),
        Some("RequestError") => Ok(WsMessage::RequestError { request_id }),
        _ => Err(ERR),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_source_stream_split_across_reads() {
        let mut p = EventSourceParser::new();
        assert!(p.push(b": hello\n\nevent: ping\ndata: {\"interval\":60}\n\nevent: st").unwrap() == vec![PushEvent::Ping]);
        let evs = p.push(b"ate\r\ndata: {\"@type\":\"StateChange\",\r\ndata: \"changed\":{\"a1\":{\"Email\":\"s2\"}}}\r\n\r\n").unwrap();
        let [PushEvent::State(sc)] = evs.as_slice() else { panic!("{evs:?}") };
        assert!(sc.touches_mail("a1") && !sc.touches_mail("a2"));
        assert_eq!(sc.changed["a1"]["Email"], "s2");
    }

    #[test]
    fn hostile_streams_fail_cleanly() {
        let mut p = EventSourceParser::new();
        assert!(p.push(b"event: state\ndata: {not json}\n\n").is_err());
        let mut p = EventSourceParser::new();
        assert!(p.push(b"event: state\ndata: {\"@type\":\"Other\"}\n\n").is_err());
        let mut p = EventSourceParser::new();
        assert!(p.push(&vec![b'a'; MAX_EVENT + 1]).is_err());
    }

    #[test]
    fn websocket_messages() {
        assert_eq!(
            serde_json::from_str::<Value>(&ws_push_enable(Some("p1"))).unwrap()["@type"],
            "WebSocketPushEnable"
        );
        let mut r = Request::new(false, false);
        r.call("Mailbox/get", json!({"accountId": "a1"}));
        let sent: Value = serde_json::from_str(&ws_request(&r, "r1")).unwrap();
        assert_eq!((sent["@type"].as_str(), sent["id"].as_str()), (Some("Request"), Some("r1")));
        let m = parse_ws_message(r#"{"@type":"StateChange","changed":{"a1":{"Mailbox":"m2"}}}"#).unwrap();
        assert!(matches!(m, WsMessage::StateChange(sc) if sc.touches_mail("a1")));
        let m = parse_ws_message(r#"{"@type":"Response","requestId":"r1","methodResponses":[]}"#).unwrap();
        assert!(matches!(m, WsMessage::Response { request_id: Some(id), .. } if id == "r1"));
        assert!(parse_ws_message("[]").is_err());
    }
}
