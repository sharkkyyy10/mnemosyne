//! Server-sent events (streaming completions).
//!
//! - **Miss:** upstream bytes are piped to the client unchanged while `delta.content` is
//!   accumulated; on `[DONE]` the assembled completion is stored like a normal answer.
//!   When personal data was masked, events are re-encoded with the placeholders restored
//!   (a placeholder split across two events is held back until it is complete).
//! - **Hit:** the cached answer is replayed as standard chunks of about 24 characters,
//!   ending with `data: [DONE]`.

use std::convert::Infallible;
use std::sync::Arc;
use std::time::Instant;

use axum::body::{Body, Bytes};
use axum::http::StatusCode;
use axum::response::Response;
use futures_util::StreamExt;
use serde_json::{json, Value};

use crate::budget::{cost_micro_eur, estimate_tokens};
use crate::request::Prepared;
use crate::server::{now_secs, random_u64, store_answer, streaming_response, AppState, Keyed};

/// Characters per synthetic chunk on a streamed hit.
pub const HIT_CHUNK_CHARS: usize = 24;

/// Accumulates a streamed completion from SSE bytes.
#[derive(Debug, Default)]
pub struct Accumulator {
    buf: Vec<u8>,
    /// Concatenated `delta.content`.
    pub content: String,
    /// Last finish reason seen.
    pub finish_reason: Option<String>,
    /// True when a tool call appeared.
    pub tool_calls: bool,
    /// `usage` object, when the upstream sent one.
    pub usage: Option<Value>,
    /// Model reported by the upstream.
    pub model: Option<String>,
    /// True once `data: [DONE]` arrived.
    pub done: bool,
    /// More than one choice index appeared.
    pub multiple_choices: bool,
}

/// One parsed SSE event.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// A JSON data event and its raw text.
    Data(Value, String),
    /// `data: [DONE]`.
    Done,
    /// Anything else (comments, unparseable data), passed through verbatim.
    Other(String),
}

impl Accumulator {
    /// Feed bytes; returns the complete events found.
    pub fn push(&mut self, bytes: &[u8]) -> Vec<Event> {
        self.buf.extend_from_slice(bytes);
        let mut events = Vec::new();
        // Boundaries are found in bytes; only a complete event is decoded, so a character
        // split across chunks or a stray invalid byte never shifts the buffer.
        while let Some((pos, sep)) = find_boundary(&self.buf) {
            let raw = String::from_utf8_lossy(&self.buf[..pos]).into_owned();
            self.buf.drain(..pos + sep);
            events.push(self.event(&raw));
        }
        events
    }

    fn event(&mut self, raw: &str) -> Event {
        let data: Vec<&str> = raw
            .lines()
            .filter_map(|l| l.strip_prefix("data:").map(str::trim_start))
            .collect();
        if data.is_empty() {
            return Event::Other(raw.to_string());
        }
        let payload = data.join("\n");
        if payload.trim() == "[DONE]" {
            self.done = true;
            return Event::Done;
        }
        let Ok(v) = serde_json::from_str::<Value>(&payload) else {
            return Event::Other(raw.to_string());
        };
        if let Some(m) = v.get("model").and_then(Value::as_str) {
            self.model = Some(m.to_string());
        }
        if let Some(u) = v.get("usage").filter(|u| !u.is_null()) {
            self.usage = Some(u.clone());
        }
        if let Some(choices) = v.get("choices").and_then(Value::as_array) {
            for c in choices {
                if c.get("index").and_then(Value::as_u64).unwrap_or(0) != 0 {
                    self.multiple_choices = true;
                    continue;
                }
                let delta = c.get("delta");
                if let Some(s) = delta.and_then(|d| d.get("content")).and_then(Value::as_str) {
                    self.content.push_str(s);
                }
                if delta
                    .and_then(|d| d.get("tool_calls"))
                    .is_some_and(|t| !t.is_null())
                {
                    self.tool_calls = true;
                }
                if let Some(f) = c.get("finish_reason").and_then(Value::as_str) {
                    self.finish_reason = Some(f.to_string());
                }
            }
        }
        Event::Data(v, raw.to_string())
    }

    /// The assembled completion, when it may be cached.
    pub fn completion(&self, model: &str) -> Option<Value> {
        if !self.done
            || self.tool_calls
            || self.multiple_choices
            || self.finish_reason.as_deref() != Some("stop")
        {
            return None;
        }
        Some(json!({
            "id": format!("chatcmpl-mn{:016x}", random_u64()),
            "object": "chat.completion",
            "created": now_secs(),
            "model": self.model.clone().unwrap_or_else(|| model.to_string()),
            "choices": [{ "index": 0, "message": { "role": "assistant", "content": self.content }, "finish_reason": "stop" }],
            "usage": self.usage.clone().unwrap_or(Value::Null),
        }))
    }
}

fn find_boundary(buf: &[u8]) -> Option<(usize, usize)> {
    let find = |needle: &[u8]| buf.windows(needle.len()).position(|w| w == needle);
    let a = find(b"\n\n").map(|p| (p, 2));
    let b = find(b"\r\n\r\n").map(|p| (p, 4));
    match (a, b) {
        (Some(x), Some(y)) => Some(if x.0 <= y.0 { x } else { y }),
        (x, y) => x.or(y),
    }
}

fn body_from_channel(rx: tokio::sync::mpsc::Receiver<Bytes>) -> Body {
    let stream = futures_util::stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|b| (Ok::<Bytes, Infallible>(b), rx))
    });
    Body::from_stream(stream)
}

/// Pipe an upstream stream to the client, accumulating it for the cache.
#[allow(clippy::too_many_arguments)]
pub fn stream_miss(
    st: Arc<AppState>,
    tenant: String,
    prepared: &Prepared,
    keyed: Option<Keyed>,
    resp: reqwest::Response,
    status: StatusCode,
    content_type: &str,
    _started: Instant,
) -> Response {
    let (tx, rx) = tokio::sync::mpsc::channel::<Bytes>(64);
    let masked = prepared.masked.clone();
    let model = prepared.model.clone();
    let prompt_tokens = estimate_tokens(&prepared.prompt);
    let ok = status == StatusCode::OK;
    tokio::spawn(async move {
        let mut upstream = resp.bytes_stream();
        let mut acc = Accumulator::default();
        let mut unmasker = masked.stream();
        let mut client_gone = false;
        while let Some(chunk) = upstream.next().await {
            let Ok(chunk) = chunk else { break };
            let events = acc.push(&chunk);
            let out = if masked.is_clean() {
                chunk
            } else {
                let mut s = String::new();
                for e in events {
                    match e {
                        Event::Data(mut v, _) => {
                            if let Some(c) = v.pointer_mut("/choices/0/delta/content") {
                                if let Some(text) = c.as_str() {
                                    *c = Value::String(unmasker.push(text));
                                }
                            }
                            s.push_str(&format!("data: {v}\n\n"));
                        }
                        Event::Done => {
                            let rest = unmasker.finish();
                            if !rest.is_empty() {
                                let tail = json!({"object": "chat.completion.chunk", "choices": [{"index": 0, "delta": {"content": rest}, "finish_reason": null}]});
                                s.push_str(&format!("data: {tail}\n\n"));
                            }
                            s.push_str("data: [DONE]\n\n");
                        }
                        Event::Other(raw) => s.push_str(&format!("{raw}\n\n")),
                    }
                }
                Bytes::from(s)
            };
            if !client_gone && !out.is_empty() && tx.send(out).await.is_err() {
                // Keep reading so the answer can still be cached.
                client_gone = true;
            }
        }
        drop(tx);
        if !ok {
            return;
        }
        let usage = acc.usage.clone().unwrap_or_else(|| {
            json!({ "prompt_tokens": prompt_tokens, "completion_tokens": estimate_tokens(&acc.content) })
        });
        st.charge(
            &tenant,
            cost_micro_eur(Some(&usage), st.config.price(&model)),
        );
        if let (Some(keyed), Some(mut completion)) = (keyed, acc.completion(&model)) {
            completion["usage"] = usage;
            if let Ok(bytes) = serde_json::to_vec(&completion) {
                store_answer(&st, &keyed, &bytes);
            }
            crate::shadow::label_miss(&st, &keyed, &acc.content);
        }
    });
    streaming_response(status, content_type, body_from_channel(rx))
}

/// Split text into chunks of at most `n` characters (on character boundaries).
pub fn chunks(text: &str, n: usize) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    chars.chunks(n.max(1)).map(|c| c.iter().collect()).collect()
}

/// SSE bytes replaying a cached completion.
pub fn hit_events(v: &Value) -> Vec<Bytes> {
    let id = v.get("id").cloned().unwrap_or(Value::Null);
    let model = v.get("model").cloned().unwrap_or(Value::Null);
    let created = v.get("created").cloned().unwrap_or(Value::Null);
    let content = v
        .pointer("/choices/0/message/content")
        .and_then(Value::as_str)
        .unwrap_or("");
    let chunk = |delta: Value, finish: Value| {
        let c = json!({"id": id, "object": "chat.completion.chunk", "created": created, "model": model,
            "choices": [{"index": 0, "delta": delta, "finish_reason": finish}]});
        Bytes::from(format!("data: {c}\n\n"))
    };
    let mut out = vec![chunk(
        json!({"role": "assistant", "content": ""}),
        Value::Null,
    )];
    for piece in chunks(content, HIT_CHUNK_CHARS) {
        out.push(chunk(json!({"content": piece}), Value::Null));
    }
    out.push(chunk(json!({}), json!("stop")));
    out.push(Bytes::from_static(b"data: [DONE]\n\n"));
    out
}

/// A streamed hit response.
pub fn hit_response(v: &Value) -> Response {
    let events = hit_events(v);
    let stream = futures_util::stream::iter(events.into_iter().map(Ok::<Bytes, Infallible>));
    streaming_response(
        StatusCode::OK,
        "text/event-stream",
        Body::from_stream(stream),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accumulates_split_events() {
        let mut a = Accumulator::default();
        let s = "data: {\"model\":\"m\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Hel\"}}]}\n\ndata: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"lo\"},\"finish_reason\":\"stop\"}]}\r\n\r\ndata: [DONE]\n\n";
        for piece in s.as_bytes().chunks(7) {
            a.push(piece);
        }
        assert_eq!(a.content, "Hello");
        assert!(a.done);
        let c = a.completion("x").unwrap();
        assert_eq!(c["choices"][0]["message"]["content"], "Hello");
        assert_eq!(c["model"], "m");
    }

    #[test]
    fn split_characters_and_invalid_bytes_do_not_shift_events() {
        let first = "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"café ☕\"}}]}\n\n";
        let bytes = first.as_bytes();
        let mut a = Accumulator::default();
        // Feed one byte at a time, so every multibyte character is split.
        for b in bytes {
            a.push(std::slice::from_ref(b));
        }
        let mut bad = b"data: \xff not json\n\n".to_vec();
        bad.extend_from_slice(b"data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"!\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n");
        let events = a.push(&bad);
        assert_eq!(events.len(), 3);
        assert!(
            matches!(events[0], Event::Other(_)),
            "invalid JSON passes through"
        );
        assert_eq!(a.content, "café ☕!");
        assert!(a.completion("m").is_some());
    }

    #[test]
    fn tool_calls_and_truncation_are_not_storable() {
        let mut a = Accumulator::default();
        a.push(b"data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{}]},\"finish_reason\":\"tool_calls\"}]}\n\ndata: [DONE]\n\n");
        assert!(a.completion("m").is_none());
        let mut b = Accumulator::default();
        b.push(b"data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"x\"},\"finish_reason\":\"length\"}]}\n\ndata: [DONE]\n\n");
        assert!(b.completion("m").is_none());
    }

    #[test]
    fn hit_events_are_valid_sse() {
        let v = json!({"id": "i", "model": "m", "created": 1, "choices": [{"message": {"content": "é".repeat(50)}}]});
        let ev = hit_events(&v);
        assert_eq!(ev.last().unwrap().as_ref(), b"data: [DONE]\n\n");
        let mut a = Accumulator::default();
        for e in &ev {
            a.push(e);
        }
        assert_eq!(a.content, "é".repeat(50));
        assert_eq!(a.finish_reason.as_deref(), Some("stop"));
        assert_eq!(chunks("abcdefghij", 4), vec!["abcd", "efgh", "ij"]);
    }
}
