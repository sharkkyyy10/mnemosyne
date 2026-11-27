//! The conformal guarantee on the synthetic corpus: over 50 seeds, the mean empirical
//! false-hit rate on held-out negatives is at most α + 0.005 for α = 0.01.

use std::collections::HashMap;

use mnemosyne_core::conformal::{recalibrate, EmbeddedPair};
use mnemosyne_core::corpus::{labelled_pairs, template_prompts, Prompt};
use mnemosyne_core::embed::{dot, Embedder, HashEmbedder};
use mnemosyne_core::rng::Rng;
use mnemosyne_core::template::analyze;

struct Space {
    embedder: HashEmbedder,
    cache: HashMap<(u16, u8), Vec<f32>>,
}

impl Space {
    fn new() -> Self {
        let mut embedder = HashEmbedder::default();
        let prompts = template_prompts();
        for p in &prompts {
            embedder.observe(&analyze(&p.text()).text);
        }
        let cache = prompts
            .iter()
            .map(|p| {
                (
                    (p.intent, p.frame),
                    embedder.embed(&analyze(&p.text()).text),
                )
            })
            .collect();
        Space { embedder, cache }
    }

    fn vec(&self, p: &Prompt) -> &[f32] {
        &self.cache[&(p.intent, p.frame)]
    }
}

fn run_seed(space: &Space, seed: u64, alpha: f64) -> (f64, usize) {
    let mut pairs: Vec<EmbeddedPair> = labelled_pairs(seed, 20_000)
        .iter()
        .map(|(a, b)| EmbeddedPair {
            sim: dot(space.vec(a), space.vec(b)),
            same_answer: a.answer_key() == b.answer_key(),
            embedding: space.vec(a).to_vec(),
        })
        .collect();
    Rng::new(seed ^ 0xABCD).shuffle(&mut pairs);
    let (cal, test) = pairs.split_at(pairs.len() / 2);
    let calibration = recalibrate(cal, alpha, 0.80, 1);
    let negatives: Vec<&EmbeddedPair> = test.iter().filter(|p| !p.same_answer).collect();
    let false_hits = negatives
        .iter()
        .filter(|p| p.sim >= calibration.tau_for(&p.embedding))
        .count();
    (
        false_hits as f64 / negatives.len() as f64,
        calibration.taus.len(),
    )
}

#[test]
fn mean_false_hit_rate_is_bounded_over_50_seeds() {
    let space = Space::new();
    assert!(space.embedder.idf.docs > 0);
    let alpha = 0.01;
    let results: Vec<(f64, usize)> = std::thread::scope(|s| {
        let handles: Vec<_> = (0..50u64)
            .map(|seed| {
                let space = &space;
                s.spawn(move || run_seed(space, 1000 + seed, alpha))
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    let mean = results.iter().map(|r| r.0).sum::<f64>() / results.len() as f64;
    let max = results.iter().map(|r| r.0).fold(0.0, f64::max);
    println!(
        "mean false-hit rate {mean:.5} (max {max:.5}) over {} seeds, {} regions",
        results.len(),
        results[0].1
    );
    assert!(
        results.iter().all(|r| r.1 > 1),
        "Mondrian regions must be in use"
    );
    assert!(
        mean <= alpha + 0.005,
        "mean false-hit rate {mean} exceeds {}",
        alpha + 0.005
    );
}
