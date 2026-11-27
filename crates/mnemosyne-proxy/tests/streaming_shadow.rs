//! Streaming, shadow verification and recalibration.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::sync::atomic::Ordering;
use std::time::Duration;

use common::{chat, spawn, sse_bytes};
use mnemosyne_core::rng::Rng;
use mnemosyne_proxy::sse::Accumulator;
use serde_json::{json, Value};

async fn wait_for(mut f: impl FnMut() -> bool) {
    for _ in 0..400 {
        if f() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("condition not reached in time");
}

fn streaming(prompt: &str) -> Value {
    let mut b = chat(prompt);
    b["stream"] = json!(true);
    b
}

#[tokio::test]
async fn streaming_miss_is_byte_for_byte_then_cached() {
    let h = spawn("").await;
    let prompt = "What is the refund policy for France?";
    let r = h.post("key-acme", &streaming(prompt)).await;
    assert_eq!(r.headers()["x-mnemosyne"], "miss");
    assert!(r.headers()["content-type"]
        .to_str()
        .unwrap()
        .starts_with("text/event-stream"));
    let body = r.text().await.unwrap();
    assert_eq!(
        body,
        sse_bytes(&format!("Answer to: {prompt}")),
        "stream must pass through unchanged"
    );
    wait_for(|| h.state.engine.read().unwrap().len() == 1).await;
    let (hdr, v) = h.ask("key-acme", prompt).await;
    assert_eq!(hdr, "hit");
    assert_eq!(
        v["choices"][0]["message"]["content"],
        format!("Answer to: {prompt}")
    );
}

#[tokio::test]
async fn streaming_hit_is_valid_sse_ending_with_done() {
    let h = spawn("").await;
    let prompt = "Explain the warranty period for a laptop in Germany";
    h.ask("key-acme", prompt).await;
    let r = h.post("key-acme", &streaming(prompt)).await;
    assert_eq!(r.headers()["x-mnemosyne"], "hit");
    let body = r.text().await.unwrap();
    assert!(body.ends_with("data: [DONE]\n\n"), "{body}");
    let mut acc = Accumulator::default();
    acc.push(body.as_bytes());
    assert!(acc.done);
    assert_eq!(acc.content, format!("Answer to: {prompt}"));
    assert_eq!(acc.finish_reason.as_deref(), Some("stop"));
    for event in body
        .split("\n\n")
        .filter(|e| !e.is_empty() && *e != "data: [DONE]")
    {
        let v: Value = serde_json::from_str(event.strip_prefix("data: ").unwrap()).unwrap();
        assert_eq!(v["object"], "chat.completion.chunk");
        if let Some(c) = v["choices"][0]["delta"]["content"].as_str() {
            assert!(c.chars().count() <= 24);
        }
    }
    assert_eq!(h.mock.calls(), 1);
}

#[tokio::test]
async fn streaming_miss_restores_masked_values() {
    let h = spawn("").await;
    let r = h
        .post(
            "key-acme",
            &streaming("Write a short note to jane.doe@example.org please"),
        )
        .await;
    let body = r.text().await.unwrap();
    let mut acc = Accumulator::default();
    acc.push(body.as_bytes());
    assert!(
        acc.content.contains("jane.doe@example.org"),
        "{}",
        acc.content
    );
    assert!(!h.mock.last_body().to_string().contains("jane.doe"));
    assert!(body.ends_with("data: [DONE]\n\n"));
}

#[tokio::test]
async fn seeded_shadow_sampler_triggers_exactly_the_expected_verifications() {
    let h = spawn("[cache]\nshadow_rate = 0.5\nshadow_seed = 42").await;
    let prompt = "What is the delivery time for a phone in Italy?";
    h.ask("key-acme", prompt).await; // miss with an empty cache: no draw
    let mut expected = 0;
    let mut rng = Rng::new(42);
    for _ in 0..20 {
        let (hdr, _) = h.ask("key-acme", prompt).await;
        assert_eq!(hdr, "hit");
        if rng.chance(0.5) {
            expected += 1;
        }
    }
    assert!(expected > 0 && expected < 20);
    wait_for(|| h.state.metrics.verified_hits.load(Ordering::SeqCst) == expected).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        h.state.metrics.verified_hits.load(Ordering::SeqCst),
        expected
    );
    assert_eq!(h.mock.calls() as u64, 1 + expected);
    assert_eq!(h.state.metrics.false_hits.load(Ordering::SeqCst), 0);
    let v: Value = h.get("/stats").await.json().await.unwrap();
    assert_eq!(v["false_hit_estimate"]["verified_hits"], expected);
    assert_eq!(v["false_hit_estimate"]["ci95_low"], 0.0);
    assert!(v["false_hit_estimate"]["ci95_high"].as_f64().unwrap() > 0.0);
}

#[tokio::test]
async fn disagreement_is_recorded_as_a_negative_pair() {
    let h = spawn("[cache]\nshadow_rate = 1.0\nshadow_seed = 1").await;
    let prompt = "What is the return window for a camera in Spain?";
    h.ask("key-acme", prompt).await;
    *h.mock.fixed_answer.lock().unwrap() =
        Some("Returns are accepted within 14 days, see clause 9.".into());
    let (hdr, _) = h.ask("key-acme", prompt).await;
    assert_eq!(hdr, "hit");
    wait_for(|| h.state.metrics.false_hits.load(Ordering::SeqCst) == 1).await;
    let pairs = h.state.store.lock().unwrap().pairs().unwrap();
    assert_eq!(pairs.len(), 1);
    assert!(!pairs[0].same_answer, "a disagreement is a negative pair");
    assert!(pairs[0].sim > 0.99);
    assert_eq!(
        h.state.engine.read().unwrap().len(),
        0,
        "the wrong entry is dropped"
    );
    let (again, _) = h.ask("key-acme", prompt).await;
    assert_eq!(again, "miss");
}

#[tokio::test]
async fn near_misses_are_labelled_and_trigger_recalibration() {
    let h = spawn("[cache]\nshadow_rate = 1.0\nshadow_seed = 3\nalpha = 0.2\nrecalibrate_every = 5\ninitial_tau = 0.99\ntau_floor = 0.5").await;
    for product in [
        "laptop", "phone", "tablet", "camera", "printer", "monitor", "keyboard", "router",
    ] {
        h.ask(
            "key-acme",
            &format!("What is the refund policy for a {product} in France?"),
        )
        .await;
    }
    let labels = h.state.metrics.labels.load(Ordering::SeqCst);
    assert!(labels >= 5, "expected near-miss labels, got {labels}");
    let pairs = h.state.store.lock().unwrap().pairs().unwrap();
    assert!(pairs.iter().all(|p| p.sim >= 0.5 && !p.same_answer));
    assert!(h.state.metrics.recalibrations.load(Ordering::SeqCst) >= 1);
    let cal = h.state.engine.read().unwrap().calibration.clone();
    assert!(cal.version >= 1 && cal.n_neg >= 4);
    assert!(cal.global_tau >= 0.5);
    let r = h
        .client
        .post(format!("{}/admin/recalibrate", h.url))
        .bearer_auth(common::ADMIN)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
}
