//! Index benchmark: top-k = 8 over 100,000 × 512 vectors on one core.
//!
//! `cargo run --release -p mnemosyne-core --example index_bench`

use std::time::Instant;

use mnemosyne_core::corpus::{Prompt, COUNTRIES};
use mnemosyne_core::embed::{normalize, Embedder, HashEmbedder};
use mnemosyne_core::index::{FlatIndex, VectorIndex};
use mnemosyne_core::rng::Rng;
use mnemosyne_core::template::analyze;

fn main() {
    let n = 100_000usize;
    let embedder = HashEmbedder::default();
    let mut rng = Rng::new(0x1DE7);
    let mut index = FlatIndex::new(embedder.dim());
    // Realistic clustered vectors: synthetic templates with a little per-entry noise.
    let base: Vec<Vec<f32>> = (0..1440)
        .map(|i| {
            let p = Prompt {
                intent: (i / 6) as u16,
                frame: (i % 6) as u8,
                country: 0,
                extra: 0,
            };
            embedder.embed(&analyze(&p.text()).text)
        })
        .collect();
    for id in 0..n as u64 {
        let b = &base[rng.below(base.len())];
        let mut v: Vec<f32> = b.iter().map(|x| x + 0.02 * rng.normal() as f32).collect();
        normalize(&mut v);
        index.insert(id, 0, &v);
    }
    let queries: Vec<Vec<f32>> = (0..200)
        .map(|i| {
            embedder.embed(
                &analyze(
                    &Prompt {
                        intent: (i * 7 % 240) as u16,
                        frame: (i % 6) as u8,
                        country: (i % COUNTRIES.len()) as u8,
                        extra: 0,
                    }
                    .text(),
                )
                .text,
            )
        })
        .collect();
    let mut times = Vec::new();
    let mut checked = 0;
    for (i, q) in queries.iter().enumerate() {
        let t = Instant::now();
        let hits = index.top_k(q, 8, None);
        times.push(t.elapsed().as_secs_f64() * 1000.0);
        if i % 20 == 0 {
            let naive = index.top_k_naive(q, 8, None);
            assert_eq!(
                hits.iter().map(|h| h.0).collect::<Vec<_>>(),
                naive.iter().map(|h| h.0).collect::<Vec<_>>()
            );
            checked += 1;
        }
    }
    times.sort_by(f64::total_cmp);
    let p50 = times[times.len() / 2];
    let p99 = times[times.len() * 99 / 100];
    let t = Instant::now();
    for q in queries.iter().take(20) {
        let _ = index.top_k_naive(q, 8, None);
    }
    let naive_ms = t.elapsed().as_secs_f64() * 1000.0 / 20.0;
    println!("index: {n} x {} dims, top-8, one core", embedder.dim());
    println!("  exact two-pass: p50 {p50:.2} ms, p99 {p99:.2} ms ({checked} results verified against brute force)");
    println!("  brute-force f32: {naive_ms:.2} ms per query");
    println!(
        "  target < 5 ms: {}",
        if p50 < 5.0 { "PASS" } else { "FAIL" }
    );
}
