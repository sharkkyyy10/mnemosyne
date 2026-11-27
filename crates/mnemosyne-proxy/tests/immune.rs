//! The cache immune system through the proxy.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::{chat, spawn, spawn_with, ADMIN};
use serde_json::{json, Value};

const PRO: &str = "What is the monthly price of the pro plan for a laptop in France?";
const MAX: &str = "What is the monthly price of the max plan for a laptop in France?";

#[tokio::test]
async fn a_reported_false_hit_becomes_an_antibody() {
    let h = spawn("[cache]\ninitial_tau = 0.80\ntau_floor = 0.5").await;
    h.ask("key-acme", PRO).await;
    let r = h.post("key-acme", &chat(MAX)).await;
    assert_eq!(
        r.headers()["x-mnemosyne"],
        "hit",
        "the tier word is not a slot: a false hit"
    );
    let entry = r.headers()["x-mnemosyne-entry"]
        .to_str()
        .unwrap()
        .to_string();
    let report = h
        .client
        .post(format!("{}/admin/false-hit", h.url))
        .bearer_auth(ADMIN)
        .json(&json!({"tenant": "acme", "entry": entry, "prompt": MAX}))
        .send()
        .await
        .unwrap();
    assert_eq!(report.status(), 200);
    let v: Value = report.json().await.unwrap();
    assert!(
        v["antibody"].as_str().unwrap().starts_with("LEARNED_"),
        "{v}"
    );
    // The wrong entry is gone; cache "pro" again, then "max" is told apart.
    h.ask("key-acme", PRO).await;
    let r = h.post("key-acme", &chat(MAX)).await;
    assert_eq!(r.headers()["x-mnemosyne"], "miss");
    assert!(r.headers()["x-mnemosyne-reason"]
        .to_str()
        .unwrap()
        .starts_with("LEARNED_"));
    let (again, _) = h.ask("key-acme", PRO).await;
    assert_eq!(again, "hit", "the same tier still hits");
    let stats: Value = h.get("/stats").await.json().await.unwrap();
    assert_eq!(stats["immune"]["antibodies"], 1);
    assert!(stats["immune"]["blocks"].as_u64().unwrap() >= 1);
    // Another tenant does not inherit a private antibody.
    h.ask("key-globex", PRO).await;
    let (other, _) = h.ask("key-globex", MAX).await;
    assert_eq!(other, "hit");
    // Antibodies survive a restart.
    let restarted =
        mnemosyne_proxy::server::AppState::new(h.state.config.clone(), h.state.secrets.clone())
            .unwrap();
    assert_eq!(restarted.immune.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn moonshot_off_does_not_block() {
    let h = spawn_with(
        "moonshot = false",
        "[cache]\ninitial_tau = 0.80\ntau_floor = 0.5",
    )
    .await;
    h.ask("key-acme", PRO).await;
    let r = h.post("key-acme", &chat(MAX)).await;
    let entry = r.headers()["x-mnemosyne-entry"]
        .to_str()
        .unwrap()
        .to_string();
    h.client
        .post(format!("{}/admin/false-hit", h.url))
        .bearer_auth(ADMIN)
        .json(&json!({"tenant": "acme", "entry": entry, "prompt": MAX}))
        .send()
        .await
        .unwrap();
    assert!(h.state.immune.lock().unwrap().is_empty());
}
