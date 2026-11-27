//! Test harness: an in-process mock upstream and a proxy on ephemeral ports.
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used)]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::extract::State;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use mnemosyne_proxy::config::{Config, Secrets};
use mnemosyne_proxy::server::{router, AppState};
use serde_json::{json, Value};

/// What the mock upstream saw and how it behaves.
#[derive(Default)]
pub struct Mock {
    pub calls: AtomicUsize,
    pub bodies: Mutex<Vec<Value>>,
    /// Answer override: when set, every answer is this text.
    pub fixed_answer: Mutex<Option<String>>,
    /// Latency jitter range in ms (min, max).
    pub latency_ms: Mutex<(u64, u64)>,
    pub jitter_state: AtomicUsize,
}

impl Mock {
    pub fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
    pub fn last_body(&self) -> Value {
        self.bodies
            .lock()
            .unwrap()
            .last()
            .cloned()
            .unwrap_or(Value::Null)
    }
}

fn last_user(body: &Value) -> String {
    body["messages"]
        .as_array()
        .and_then(|m| m.iter().rev().find(|m| m["role"] == "user"))
        .and_then(|m| m["content"].as_str())
        .unwrap_or("")
        .to_string()
}

pub fn answer_for(mock: &Mock, body: &Value) -> String {
    mock.fixed_answer
        .lock()
        .unwrap()
        .clone()
        .unwrap_or_else(|| format!("Answer to: {}", last_user(body)))
}

/// The exact SSE bytes the mock sends for an answer.
pub fn sse_bytes(answer: &str) -> String {
    let mut out = String::new();
    let words: Vec<&str> = answer.split_inclusive(' ').collect();
    out.push_str("data: {\"id\":\"up-1\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"m\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"\"},\"finish_reason\":null}]}\n\n");
    for w in words {
        let chunk = json!({"id":"up-1","object":"chat.completion.chunk","created":1,"model":"m","choices":[{"index":0,"delta":{"content":w},"finish_reason":null}]});
        out.push_str(&format!("data: {chunk}\n\n"));
    }
    out.push_str("data: {\"id\":\"up-1\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"m\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n");
    out.push_str("data: [DONE]\n\n");
    out
}

async fn upstream(State(mock): State<Arc<Mock>>, Json(body): Json<Value>) -> Response {
    mock.calls.fetch_add(1, Ordering::SeqCst);
    mock.bodies.lock().unwrap().push(body.clone());
    let (lo, hi) = *mock.latency_ms.lock().unwrap();
    if hi > 0 {
        // Deterministic jitter.
        let n = mock.jitter_state.fetch_add(1, Ordering::SeqCst) as u64;
        let x = (n.wrapping_mul(2654435761) % 1000) as f64 / 1000.0;
        let ms = lo + ((hi - lo) as f64 * x) as u64;
        tokio::time::sleep(Duration::from_millis(ms)).await;
    }
    let answer = answer_for(&mock, &body);
    if body.get("stream").and_then(Value::as_bool) == Some(true) {
        return Response::builder()
            .header("content-type", "text/event-stream")
            .body(Body::from(sse_bytes(&answer)))
            .unwrap();
    }
    if body.get("tools").is_some() {
        return Json(json!({"id":"up-t","object":"chat.completion","created":1,"model":"m","choices":[{"index":0,
            "message":{"role":"assistant","content":null,"tool_calls":[{"id":"c1","type":"function","function":{"name":"f","arguments":"{}"}}]},
            "finish_reason":"tool_calls"}],"usage":{"prompt_tokens":10,"completion_tokens":5,"total_tokens":15}})).into_response();
    }
    Json(json!({"id":"up-1","object":"chat.completion","created":1,"model":body["model"],"choices":[{"index":0,
        "message":{"role":"assistant","content":answer},"finish_reason":"stop"}],
        "usage":{"prompt_tokens":10,"completion_tokens":20,"total_tokens":30}})).into_response()
}

pub async fn spawn_mock() -> (String, Arc<Mock>) {
    let mock = Arc::new(Mock::default());
    let app = Router::new()
        .route("/v1/chat/completions", post(upstream))
        .with_state(mock.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (format!("http://{addr}/v1"), mock)
}

pub struct Harness {
    pub url: String,
    pub state: Arc<AppState>,
    pub mock: Arc<Mock>,
    pub client: reqwest::Client,
    _dir: tempfile::TempDir,
}

pub const ADMIN: &str = "admin-secret";

pub async fn spawn(extra: &str) -> Harness {
    spawn_with("", extra).await
}

/// Like [`spawn`], with top-level keys (such as `moonshot`) placed before every table.
pub async fn spawn_with(root: &str, extra: &str) -> Harness {
    let (upstream_url, mock) = spawn_mock().await;
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("m.db");
    let text = format!(
        r#"
{root}
[server]
database = "{}"
[upstream]
base_url = "{upstream_url}"
timeout_ms = 10000
[tenants.acme]
api_keys = ["key-acme"]
[tenants.globex]
api_keys = ["key-globex"]
[tenants.initech]
api_keys = ["key-initech"]
[tenants.poor]
api_keys = ["key-poor"]
monthly_budget_eur = 0.0001
[tenants.open]
[prices.m]
input_eur_per_mtok = 5.0
output_eur_per_mtok = 5.0
{extra}
"#,
        db.display()
    );
    let config = Config::parse(&text).unwrap();
    let secrets = Secrets {
        master_key: [9u8; 32],
        upstream_key: Some("up-key".into()),
        admin_token: Some(ADMIN.into()),
    };
    let state = AppState::new(config, secrets).unwrap();
    let app = router(state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Harness {
        url: format!("http://{addr}"),
        state,
        mock,
        client: reqwest::Client::new(),
        _dir: dir,
    }
}

pub fn chat(prompt: &str) -> Value {
    json!({"model": "m", "temperature": 0, "messages": [{"role": "user", "content": prompt}]})
}

impl Harness {
    pub async fn post(&self, key: &str, body: &Value) -> reqwest::Response {
        self.client
            .post(format!("{}/v1/chat/completions", self.url))
            .bearer_auth(key)
            .json(body)
            .send()
            .await
            .unwrap()
    }

    pub async fn ask(&self, key: &str, prompt: &str) -> (String, Value) {
        let r = self.post(key, &chat(prompt)).await;
        let h = r
            .headers()
            .get("x-mnemosyne")
            .map(|v| v.to_str().unwrap().to_string())
            .unwrap_or_default();
        let v: Value = r.json().await.unwrap();
        (h, v)
    }

    pub async fn get(&self, path: &str) -> reqwest::Response {
        self.client
            .get(format!("{}{path}", self.url))
            .send()
            .await
            .unwrap()
    }
}
