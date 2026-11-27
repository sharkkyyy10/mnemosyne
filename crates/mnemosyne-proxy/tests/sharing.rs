//! Crowd-proven sharing: k-tenant promotion and latency padding.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::sync::atomic::Ordering;
use std::time::Instant;

use common::{chat, spawn};
use serde_json::Value;

const Q: &str = "What is the warranty period for a camera in Portugal?";

async fn ask_open(h: &common::Harness, prompt: &str) -> (String, Value) {
    let r = h
        .client
        .post(format!("{}/v1/chat/completions", h.url))
        .header("x-mnemosyne-tenant", "open")
        .json(&chat(prompt))
        .send()
        .await
        .unwrap();
    let hdr = r.headers()["x-mnemosyne"].to_str().unwrap().to_string();
    (hdr, r.json().await.unwrap())
}

#[tokio::test]
async fn private_until_the_third_distinct_tenant() {
    let h = spawn("[sharing]\npad_cross_tenant = false").await;
    h.ask("key-acme", Q).await;
    h.ask("key-acme", Q).await; // a hit: does not count again
    h.ask("key-globex", Q).await;
    assert_eq!(
        h.state.engine.read().unwrap().shared_count(),
        0,
        "two tenants are not enough"
    );
    let calls = h.mock.calls();
    let (hdr, _) = ask_open(&h, Q).await;
    assert_eq!(hdr, "miss");
    assert_eq!(
        h.mock.calls(),
        calls + 1,
        "still private: the fourth tenant pays"
    );
    assert_eq!(
        h.state.engine.read().unwrap().shared_count(),
        1,
        "the third distinct tenant promotes it"
    );
    let calls = h.mock.calls();
    let (hdr, v) = h.ask("key-initech", Q).await;
    assert_eq!(hdr, "miss", "a shared hit is presented like a miss");
    assert_eq!(h.mock.calls(), calls, "but served from the shared entry");
    assert_eq!(
        v["choices"][0]["message"]["content"],
        format!("Answer to: {Q}")
    );
    assert_eq!(h.state.metrics.cross_tenant_hits.load(Ordering::SeqCst), 1);
    let m = h.get("/metrics").await.text().await.unwrap();
    assert!(m.contains("mnemosyne_shared_entries 1"));
    assert!(m.contains("mnemosyne_cross_tenant_hits 1"));
}

#[tokio::test]
async fn personal_data_is_never_promoted() {
    let h = spawn("[sharing]\npad_cross_tenant = false").await;
    let p = "Reply to jane@example.org about the warranty in Spain";
    for key in ["key-acme", "key-globex", "key-initech"] {
        h.ask(key, p).await;
    }
    ask_open(&h, p).await;
    assert_eq!(h.state.engine.read().unwrap().shared_count(), 0);
    assert_eq!(h.state.metrics.promotions.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_tenant_never_hits_another_tenants_private_entry() {
    let h = spawn("").await;
    h.ask("key-acme", Q).await;
    let calls = h.mock.calls();
    let (hdr, _) = h.ask("key-globex", Q).await;
    assert_eq!(hdr, "miss");
    assert_eq!(h.mock.calls(), calls + 1);
    assert_eq!(h.state.metrics.cross_tenant_hits.load(Ordering::SeqCst), 0);
}

/// Two-sample Kolmogorov–Smirnov statistic.
fn ks(mut a: Vec<f64>, mut b: Vec<f64>) -> f64 {
    a.sort_by(f64::total_cmp);
    b.sort_by(f64::total_cmp);
    let (mut i, mut j, mut d) = (0usize, 0usize, 0f64);
    while i < a.len() && j < b.len() {
        let x = a[i].min(b[j]);
        while i < a.len() && a[i] <= x {
            i += 1;
        }
        while j < b.len() && b[j] <= x {
            j += 1;
        }
        d = d.max((i as f64 / a.len() as f64 - j as f64 / b.len() as f64).abs());
    }
    d
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn shared_hits_are_indistinguishable_from_misses_by_timing() {
    let h = spawn("").await;
    *h.mock.latency_ms.lock().unwrap() = (10, 40);
    for key in ["key-acme", "key-globex", "key-initech"] {
        h.ask(key, Q).await;
    }
    assert_eq!(h.state.engine.read().unwrap().shared_count(), 1);
    let n = 200;
    let mut misses = Vec::new();
    for i in 0..n {
        let t = Instant::now();
        let (hdr, _) = ask_open(&h, &format!("What is the status of order {}?", 10_000 + i)).await;
        misses.push(t.elapsed().as_secs_f64() * 1000.0);
        assert_eq!(hdr, "miss");
    }
    let calls = h.mock.calls();
    let mut hits = Vec::new();
    for _ in 0..n {
        let t = Instant::now();
        let (hdr, _) = ask_open(&h, Q).await;
        hits.push(t.elapsed().as_secs_f64() * 1000.0);
        assert_eq!(hdr, "miss");
    }
    assert_eq!(h.mock.calls(), calls, "all were shared hits");
    assert_eq!(
        h.state.metrics.cross_tenant_hits.load(Ordering::SeqCst),
        n as u64
    );
    let d = ks(misses.clone(), hits.clone());
    // Critical value of the two-sample KS test at p = 0.01: 1.628 * sqrt((n + m) / (n m)).
    let critical = 1.628 * ((2.0 * n as f64) / (n as f64 * n as f64)).sqrt();
    let mean = |v: &[f64]| v.iter().sum::<f64>() / v.len() as f64;
    println!(
        "KS D = {d:.4} (critical {critical:.4}); mean miss {:.1} ms, mean shared hit {:.1} ms",
        mean(&misses),
        mean(&hits)
    );
    assert!(d < critical, "timing leaks: D = {d:.4} >= {critical:.4}");
    // Without padding the difference is obvious.
    let same: Vec<f64> = vec![1.0; n];
    assert!(ks(misses, same) > critical);
}
