//! Parsing and preparing a chat-completions request: bypass rules, personal-data handling
//! and the parts of the cache key (system prompt, earlier turns, last user message).

use axum::http::StatusCode;
use mnemosyne_core::pii::{self, Masked, PiiMode};
use mnemosyne_core::template::sha256_hex;
use serde_json::Value;

use crate::config::CacheConfig;

/// A rejected request.
#[derive(Debug, Clone, PartialEq)]
pub struct Reject {
    /// HTTP status.
    pub status: StatusCode,
    /// Error type.
    pub kind: &'static str,
    /// Message (never contains prompt text).
    pub message: String,
}

impl Reject {
    /// New rejection.
    pub fn new(status: StatusCode, kind: &'static str, message: impl Into<String>) -> Self {
        Reject {
            status,
            kind,
            message: message.into(),
        }
    }
}

/// A request ready for lookup or forwarding.
#[derive(Debug)]
pub struct Prepared {
    /// Body to forward upstream (personal data masked).
    pub body: Value,
    /// Requested model.
    pub model: String,
    /// `stream: true`.
    pub stream: bool,
    /// Effective temperature.
    pub temperature: f64,
    /// Masking map for the answer.
    pub masked: Masked,
    /// Masked last user message.
    pub prompt: String,
    /// SHA-256 of the system prompt.
    pub system_sha: String,
    /// SHA-256 of the earlier turns.
    pub context_sha: String,
    /// Why the cache is skipped, if it is.
    pub bypass: Option<&'static str>,
}

struct TextRef {
    msg: usize,
    part: Option<usize>,
    text: String,
}

fn collect_texts(messages: &[Value]) -> (Vec<TextRef>, bool) {
    let mut out = Vec::new();
    let mut non_text = false;
    for (i, m) in messages.iter().enumerate() {
        match m.get("content") {
            Some(Value::String(s)) => out.push(TextRef {
                msg: i,
                part: None,
                text: s.clone(),
            }),
            Some(Value::Array(parts)) => {
                for (j, p) in parts.iter().enumerate() {
                    match (
                        p.get("type").and_then(Value::as_str),
                        p.get("text").and_then(Value::as_str),
                    ) {
                        (Some("text"), Some(t)) => out.push(TextRef {
                            msg: i,
                            part: Some(j),
                            text: t.to_string(),
                        }),
                        _ => non_text = true,
                    }
                }
            }
            Some(Value::Null) | None => {}
            Some(_) => non_text = true,
        }
    }
    (out, non_text)
}

fn message_text(m: &Value) -> String {
    match m.get("content") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(parts)) => parts
            .iter()
            .filter_map(|p| p.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// Validate, mask and split a request.
pub fn prepare(
    mut body: Value,
    mode: PiiMode,
    cache: &CacheConfig,
    no_store: bool,
) -> Result<Prepared, Reject> {
    let bad = |m: &str| Reject::new(StatusCode::BAD_REQUEST, "invalid_request_error", m);
    let model = body
        .get("model")
        .and_then(Value::as_str)
        .ok_or_else(|| bad("model is required"))?
        .to_string();
    let messages = body
        .get("messages")
        .and_then(Value::as_array)
        .ok_or_else(|| bad("messages must be an array"))?;
    if messages.is_empty() {
        return Err(bad("messages must not be empty"));
    }
    let stream = body.get("stream").and_then(Value::as_bool).unwrap_or(false);
    let temperature = body
        .get("temperature")
        .and_then(Value::as_f64)
        .unwrap_or(cache.default_temperature);
    let (texts, non_text) = collect_texts(messages);

    // Personal data.
    let masked = match mode {
        PiiMode::Off => Masked::default(),
        PiiMode::Block => {
            if texts.iter().any(|t| !pii::detect(&t.text).is_empty()) {
                return Err(Reject::new(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "personal_data_blocked",
                    "the request contains personal data and pii.mode is block",
                ));
            }
            Masked::default()
        }
        PiiMode::Mask => {
            let refs: Vec<&str> = texts.iter().map(|t| t.text.as_str()).collect();
            let (parts, masked) = pii::mask_many(&refs);
            if !masked.is_clean() {
                if let Some(msgs) = body.get_mut("messages").and_then(Value::as_array_mut) {
                    for (t, new) in texts.iter().zip(parts) {
                        let Some(m) = msgs.get_mut(t.msg) else {
                            continue;
                        };
                        match t.part {
                            None => m["content"] = Value::String(new),
                            Some(j) => m["content"][j]["text"] = Value::String(new),
                        }
                    }
                }
            }
            masked
        }
    };

    let messages = body
        .get("messages")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let role = |m: &Value| {
        m.get("role")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    };
    let system: Vec<String> = messages
        .iter()
        .filter(|m| matches!(role(m).as_str(), "system" | "developer"))
        .map(message_text)
        .collect();
    let convo: Vec<&Value> = messages
        .iter()
        .filter(|m| !matches!(role(m).as_str(), "system" | "developer"))
        .collect();
    let last = convo.last().copied();
    let prompt = last
        .filter(|m| role(m) == "user")
        .map(message_text)
        .unwrap_or_default();
    let context: Vec<String> = convo
        .iter()
        .take(convo.len().saturating_sub(1))
        .map(|m| format!("{}\u{0}{}", role(m), message_text(m)))
        .collect();

    let has = |k: &str| body.get(k).is_some_and(|v| !v.is_null());
    let n = body.get("n").and_then(Value::as_u64).unwrap_or(1);
    let bypass = if has("tools") || has("tool_choice") || has("functions") || has("function_call") {
        Some("tools")
    } else if n > 1 {
        Some("n>1")
    } else if cache.bypass_hot_temperature && temperature > 0.7 {
        Some("hot-temperature")
    } else if non_text {
        Some("non-text-content")
    } else if last.is_none_or(|m| role(m) != "user") || prompt.trim().is_empty() {
        Some("no-user-message")
    } else if no_store {
        Some("client-no-store")
    } else {
        None
    };

    Ok(Prepared {
        body,
        model,
        stream,
        temperature,
        masked,
        prompt,
        system_sha: sha256_hex(&system.join("\u{0}")),
        context_sha: sha256_hex(&context.join("\u{1}")),
        bypass,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn cfg() -> CacheConfig {
        CacheConfig::default()
    }

    fn req(extra: Value) -> Value {
        let mut b = json!({"model": "m", "temperature": 0, "messages": [
            {"role": "system", "content": "be brief"},
            {"role": "user", "content": "Refund policy for France?"}
        ]});
        if let (Some(o), Some(e)) = (b.as_object_mut(), extra.as_object()) {
            for (k, v) in e {
                o.insert(k.clone(), v.clone());
            }
        }
        b
    }

    #[test]
    fn plain_request() {
        let p = prepare(req(json!({})), PiiMode::Mask, &cfg(), false).unwrap();
        assert_eq!(p.prompt, "Refund policy for France?");
        assert_eq!(p.bypass, None);
        assert_eq!(p.system_sha, sha256_hex("be brief"));
    }

    #[test]
    fn bypass_rules() {
        let b = |e: Value| {
            prepare(req(e), PiiMode::Mask, &cfg(), false)
                .unwrap()
                .bypass
        };
        assert_eq!(b(json!({"tools": [{"type": "function"}]})), Some("tools"));
        assert_eq!(b(json!({"tool_choice": "auto"})), Some("tools"));
        assert_eq!(b(json!({"n": 2})), Some("n>1"));
        assert_eq!(b(json!({"temperature": 0.9})), Some("hot-temperature"));
        assert_eq!(b(json!({"temperature": 0.7})), None);
        let mut no_temp = req(json!({}));
        no_temp.as_object_mut().unwrap().remove("temperature");
        assert_eq!(
            prepare(no_temp, PiiMode::Mask, &cfg(), false)
                .unwrap()
                .bypass,
            Some("hot-temperature")
        );
        assert_eq!(
            prepare(req(json!({})), PiiMode::Mask, &cfg(), true)
                .unwrap()
                .bypass,
            Some("client-no-store")
        );
        let img = json!({"messages": [{"role": "user", "content": [{"type": "image_url", "image_url": {"url": "x"}}]}]});
        assert_eq!(b(img), Some("non-text-content"));
        let asst = json!({"messages": [{"role": "user", "content": "hi"}, {"role": "assistant", "content": "yo"}]});
        assert_eq!(b(asst), Some("no-user-message"));
    }

    #[test]
    fn masking_rewrites_the_body_and_block_rejects() {
        let body = json!({"model": "m", "temperature": 0, "messages": [
            {"role": "user", "content": [{"type": "text", "text": "mail jane@example.org"}]}
        ]});
        let p = prepare(body.clone(), PiiMode::Mask, &cfg(), false).unwrap();
        assert_eq!(
            p.body["messages"][0]["content"][0]["text"],
            "mail [EMAIL_1]"
        );
        assert_eq!(p.prompt, "mail [EMAIL_1]");
        assert_eq!(p.masked.unmask("[EMAIL_1]"), "jane@example.org");
        let r = prepare(body, PiiMode::Block, &cfg(), false).unwrap_err();
        assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
    }

    #[test]
    fn context_separates_histories() {
        let a = json!({"model": "m", "temperature": 0, "messages": [
            {"role": "user", "content": "hi"}, {"role": "assistant", "content": "A"}, {"role": "user", "content": "why?"}]});
        let b = json!({"model": "m", "temperature": 0, "messages": [
            {"role": "user", "content": "hi"}, {"role": "assistant", "content": "B"}, {"role": "user", "content": "why?"}]});
        let pa = prepare(a, PiiMode::Mask, &cfg(), false).unwrap();
        let pb = prepare(b, PiiMode::Mask, &cfg(), false).unwrap();
        assert_eq!(pa.prompt, pb.prompt);
        assert_ne!(pa.context_sha, pb.context_sha);
    }

    #[test]
    fn invalid_requests() {
        assert!(prepare(json!({"messages": []}), PiiMode::Mask, &cfg(), false).is_err());
        assert!(prepare(json!({"model": "m"}), PiiMode::Mask, &cfg(), false).is_err());
        assert!(prepare(
            json!({"model": "m", "messages": []}),
            PiiMode::Mask,
            &cfg(),
            false
        )
        .is_err());
    }
}
