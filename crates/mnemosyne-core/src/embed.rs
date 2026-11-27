//! Embedders. The built-in [`HashEmbedder`] is deterministic and needs no model files.
//!
//! Features: character 3- to 5-grams inside each word (with `<` and `>` boundary marks),
//! word unigrams and word bigrams. Each feature is hashed with seeded xxh3-64 into
//! [`DEFAULT_DIM`] dimensions, signed by the top bit of the hash, weighted by tf × idf and
//! the vector is L2-normalised. The idf table is learned online and starts at 1.0.

use std::collections::HashMap;
use std::sync::OnceLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use xxhash_rust::xxh3::xxh3_64_with_seed;

/// Default embedding dimension.
pub const DEFAULT_DIM: usize = 512;
/// Default hashing seed.
pub const DEFAULT_SEED: u64 = 0x4D4E_454D;

/// Anything that turns text into a fixed-size, L2-normalised vector.
pub trait Embedder {
    /// Output dimension.
    fn dim(&self) -> usize;
    /// Embed one text.
    fn embed(&self, text: &str) -> Vec<f32>;
}

/// Online document-frequency table keyed by 64-bit feature hashes.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Idf {
    /// Number of documents observed.
    pub docs: u64,
    /// Document frequency per feature hash.
    pub df: HashMap<u64, u32>,
}

impl Idf {
    /// Smoothed inverse document frequency; exactly 1.0 before any document is observed.
    pub fn weight(&self, term: u64) -> f32 {
        let df = f64::from(self.df.get(&term).copied().unwrap_or(0));
        let n = self.docs as f64;
        (((1.0 + n) / (1.0 + df)).ln() + 1.0) as f32
    }

    /// Sorted `(term, df)` rows, for deterministic persistence.
    pub fn rows(&self) -> Vec<(u64, u32)> {
        let mut rows: Vec<(u64, u32)> = self.df.iter().map(|(k, v)| (*k, *v)).collect();
        rows.sort_unstable();
        rows
    }
}

/// A hashed feature: the 64-bit term hash and its raw weight.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Feature {
    /// Seeded xxh3-64 of the feature string.
    pub hash: u64,
    /// Weight before idf.
    pub weight: f32,
}

#[allow(clippy::expect_used)] // static pattern, covered by the unit tests
fn token_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| {
        Regex::new(r"\{[A-Z_0-9]+\}|[\p{L}\p{N}]+(?:'[\p{L}\p{N}]+)*").expect("valid token regex")
    })
}

/// Tokens of a template: `{KIND}` placeholders stay whole, other words are lowercased.
pub fn tokens(text: &str) -> Vec<String> {
    token_re()
        .find_iter(text)
        .map(|m| {
            let t = m.as_str();
            if t.starts_with('{') {
                t.to_string()
            } else {
                t.to_lowercase()
            }
        })
        .collect()
}

const W_UNIGRAM: f32 = 1.0;
const W_BIGRAM: f32 = 0.8;
const W_CHARS_PER_WORD: f32 = 1.2;

/// The weighted, hashed features of a text, in a deterministic order.
pub fn features(text: &str, seed: u64) -> Vec<Feature> {
    let toks = tokens(text);
    let h = |s: &str| xxh3_64_with_seed(s.as_bytes(), seed);
    let mut out = Vec::with_capacity(toks.len() * 16);
    for t in &toks {
        out.push(Feature {
            hash: h(&format!("w:{t}")),
            weight: W_UNIGRAM,
        });
        if t.starts_with('{') {
            continue;
        }
        let chars: Vec<char> = format!("<{t}>").chars().collect();
        let mut grams = Vec::new();
        for n in 3..=5 {
            if chars.len() < n {
                continue;
            }
            for w in chars.windows(n) {
                grams.push(w.iter().collect::<String>());
            }
        }
        if !grams.is_empty() {
            let each = W_CHARS_PER_WORD / grams.len() as f32;
            for g in grams {
                out.push(Feature {
                    hash: h(&format!("c:{g}")),
                    weight: each,
                });
            }
        }
    }
    for pair in toks.windows(2) {
        out.push(Feature {
            hash: h(&format!("b:{} {}", pair[0], pair[1])),
            weight: W_BIGRAM,
        });
    }
    out
}

/// Deterministic signed feature-hashing embedder with an online idf table.
#[derive(Debug, Clone)]
pub struct HashEmbedder {
    dim: usize,
    seed: u64,
    /// The learned idf table.
    pub idf: Idf,
}

impl Default for HashEmbedder {
    fn default() -> Self {
        HashEmbedder::new(DEFAULT_DIM, DEFAULT_SEED)
    }
}

impl HashEmbedder {
    /// New embedder. `dim` is rounded up to a power of two.
    pub fn new(dim: usize, seed: u64) -> Self {
        HashEmbedder {
            dim: dim.max(8).next_power_of_two(),
            seed,
            idf: Idf::default(),
        }
    }

    /// Hashing seed.
    pub fn seed(&self) -> u64 {
        self.seed
    }

    /// Record one document in the idf table.
    pub fn observe(&mut self, text: &str) {
        let mut seen: Vec<u64> = features(text, self.seed)
            .into_iter()
            .map(|f| f.hash)
            .collect();
        seen.sort_unstable();
        seen.dedup();
        for term in seen {
            *self.idf.df.entry(term).or_insert(0) += 1;
        }
        self.idf.docs += 1;
    }
}

impl Embedder for HashEmbedder {
    fn dim(&self) -> usize {
        self.dim
    }

    fn embed(&self, text: &str) -> Vec<f32> {
        let mut v = vec![0f32; self.dim];
        let mask = (self.dim - 1) as u64;
        for f in features(text, self.seed) {
            let sign = if f.hash >> 63 == 1 { -1.0 } else { 1.0 };
            let idx = ((f.hash ^ (f.hash >> 29)) & mask) as usize;
            v[idx] += sign * f.weight * self.idf.weight(f.hash);
        }
        normalize(&mut v);
        v
    }
}

/// L2-normalise in place (a zero vector stays zero).
pub fn normalize(v: &mut [f32]) {
    let n: f32 = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if n > 0.0 {
        v.iter_mut().for_each(|x| *x /= n);
    }
}

/// Dot product written in 16 independent lanes so it autovectorises and stays deterministic.
pub fn dot(a: &[f32], b: &[f32]) -> f32 {
    let n = a.len().min(b.len());
    let (ca, ra) = a[..n].as_chunks::<16>();
    let (cb, rb) = b[..n].as_chunks::<16>();
    let mut acc = [0f32; 16];
    for (x, y) in ca.iter().zip(cb) {
        for i in 0..16 {
            acc[i] += x[i] * y[i];
        }
    }
    let mut tail = 0f32;
    for (x, y) in ra.iter().zip(rb) {
        tail += x * y;
    }
    let mut s = 0f32;
    for lane in acc {
        s += lane;
    }
    s + tail
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deterministic_normalised_and_sized() {
        let e = HashEmbedder::default();
        let a = e.embed("what is the refund policy for {COUNTRY}");
        let b = e.embed("what is the refund policy for {COUNTRY}");
        assert_eq!(a, b);
        assert_eq!(a.len(), DEFAULT_DIM);
        assert!((dot(&a, &a) - 1.0).abs() < 1e-5);
        assert_eq!(e.embed("").iter().filter(|x| **x != 0.0).count(), 0);
    }

    #[test]
    fn similar_texts_are_closer_than_unrelated() {
        let e = HashEmbedder::default();
        let q = e.embed("what is the refund policy for {COUNTRY}");
        let near = e.embed("what's the refund policy for {COUNTRY}");
        let far = e.embed("write a haiku about autumn rain");
        assert!(dot(&q, &near) > 0.7, "{}", dot(&q, &near));
        assert!(dot(&q, &far) < 0.3, "{}", dot(&q, &far));
    }

    #[test]
    fn idf_starts_at_one_and_downweights_common_terms() {
        let mut e = HashEmbedder::default();
        let f = features("the policy", e.seed())[0].hash;
        assert_eq!(e.idf.weight(f), 1.0);
        for _ in 0..10 {
            e.observe("the policy");
        }
        e.observe("rare words here");
        assert!(e.idf.weight(f) < 1.2);
        let rare = features("rare", e.seed())[0].hash;
        assert!(e.idf.weight(rare) > e.idf.weight(f));
        assert_eq!(e.idf.rows().len(), e.idf.df.len());
    }

    #[test]
    fn tokens_keep_placeholders() {
        assert_eq!(
            tokens("refund for {COUNTRY}, please"),
            vec!["refund", "for", "{COUNTRY}", "please"]
        );
    }

    #[test]
    fn dot_matches_naive() {
        let a: Vec<f32> = (0..37).map(|i| i as f32 * 0.1).collect();
        let b: Vec<f32> = (0..37).map(|i| 1.0 - i as f32 * 0.01).collect();
        let naive: f32 = a.iter().zip(&b).map(|(x, y)| x * y).sum();
        assert!((dot(&a, &b) - naive).abs() < 1e-3);
    }
}
