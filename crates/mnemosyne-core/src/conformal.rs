//! Mondrian split-conformal similarity thresholds.
//!
//! Input: labelled pairs `(similarity, same_answer, cluster)`. A *negative* pair is two
//! prompts with equal slots whose answers differ: exactly the pairs that would become false
//! hits. For each region of embedding space (a k-means cluster of template embeddings) with
//! at least [`MIN_NEGATIVES`] negatives, the threshold is the split-conformal quantile of
//! its negative similarities; other regions use the global threshold computed the same way.
//!
//! **Guarantee.** If calibration negatives and a new negative pair are exchangeable, the
//! new pair's similarity exceeds the quantile `q̂ = s_(⌈(n+1)(1−α)⌉)` with probability at
//! most `α`. The stored threshold is the next float above `q̂`, so the decision rule
//! `similarity ≥ τ` is exactly `similarity > q̂` and ties cannot break the bound. When
//! `⌈(n+1)(1−α)⌉ > n` there are too few negatives to certify anything and the threshold
//! is [`NEVER`]: that region never hits.

use serde::{Deserialize, Serialize};

use crate::embed::dot;
use crate::rng::Rng;

/// Threshold meaning "never hit" (cosine similarity is at most 1).
pub const NEVER: f32 = 2.0;
/// Minimum negatives for a cluster to get its own threshold.
pub const MIN_NEGATIVES: usize = 50;
/// k-means++ seed.
pub const KMEANS_SEED: u64 = 0x4D4E;
/// Lloyd iterations.
pub const KMEANS_ITERS: usize = 25;
/// Maximum number of clusters.
pub const MAX_CLUSTERS: usize = 64;

/// One labelled pair, already assigned to a cluster.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LabeledPair {
    /// Template similarity of the two prompts.
    pub sim: f32,
    /// Whether the two answers agree.
    pub same_answer: bool,
    /// Cluster of the query template.
    pub cluster: usize,
}

/// A persisted calibration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Calibration {
    /// Target false-hit probability.
    pub alpha: f64,
    /// Lowest allowed threshold.
    pub tau_floor: f32,
    /// Threshold for regions without enough negatives.
    pub global_tau: f32,
    /// `(centroid, tau)` per region.
    pub taus: Vec<(Vec<f32>, f32)>,
    /// Negative pairs used.
    pub n_neg: usize,
    /// Positive pairs used.
    pub n_pos: usize,
    /// Incremented on every recalibration.
    pub version: u32,
}

impl Calibration {
    /// A conservative starting point before any labels exist: one global threshold.
    pub fn initial(alpha: f64, tau: f32, tau_floor: f32) -> Self {
        Calibration {
            alpha,
            tau_floor,
            global_tau: tau.max(tau_floor),
            taus: Vec::new(),
            n_neg: 0,
            n_pos: 0,
            version: 0,
        }
    }

    /// Index of the nearest centroid, if any.
    pub fn cluster_of(&self, v: &[f32]) -> Option<usize> {
        nearest(self.taus.iter().map(|(c, _)| c.as_slice()), v)
    }

    /// Threshold for a query template embedding.
    pub fn tau_for(&self, v: &[f32]) -> f32 {
        match self.cluster_of(v) {
            Some(c) => self.taus[c].1,
            None => self.global_tau,
        }
    }

    /// The decision rule: a hit needs equal slots and `similarity ≥ τ(region)`.
    pub fn is_hit(&self, slots_equal: bool, sim: f32, query: &[f32]) -> bool {
        slots_equal && sim >= self.tau_for(query)
    }
}

fn sq_dist(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| (x - y) * (x - y)).sum()
}

fn nearest<'a>(centroids: impl Iterator<Item = &'a [f32]>, v: &[f32]) -> Option<usize> {
    let mut best: Option<(usize, f32)> = None;
    for (i, c) in centroids.enumerate() {
        // ‖v − c‖² = ‖v‖² − 2 v·c + ‖c‖²; ‖v‖² is common to all centroids.
        let d = dot(c, c) - 2.0 * dot(v, c);
        if best.is_none_or(|(_, bd)| d < bd) {
            best = Some((i, d));
        }
    }
    best.map(|(i, _)| i)
}

/// Number of clusters for `n` points: `min(64, ⌊√n⌋)`, at least 1.
pub fn cluster_count(n: usize) -> usize {
    ((n as f64).sqrt().floor() as usize).clamp(1, MAX_CLUSTERS)
}

/// Seeded k-means++ followed by `iters` Lloyd iterations. Deterministic for a given input.
pub fn kmeans(points: &[Vec<f32>], k: usize, seed: u64, iters: usize) -> Vec<Vec<f32>> {
    if points.is_empty() || k == 0 {
        return Vec::new();
    }
    let k = k.min(points.len());
    let mut rng = Rng::new(seed);
    let mut centroids: Vec<Vec<f32>> = vec![points[rng.below(points.len())].clone()];
    let mut d2: Vec<f32> = points.iter().map(|p| sq_dist(p, &centroids[0])).collect();
    // Greedy k-means++: draw a few D²-weighted candidates per step and keep the one that
    // lowers the potential most (2 + ⌊ln k⌋ trials, as is standard).
    let trials = 2 + (k as f64).ln().floor() as usize;
    while centroids.len() < k {
        let total: f64 = d2.iter().map(|&x| f64::from(x)).sum();
        let mut best: Option<(f64, usize, Vec<f32>)> = None;
        for _ in 0..trials {
            let next = if total <= 0.0 {
                rng.below(points.len())
            } else {
                let mut target = rng.next_f64() * total;
                let mut chosen = points.len() - 1;
                for (i, &x) in d2.iter().enumerate() {
                    target -= f64::from(x);
                    if target <= 0.0 {
                        chosen = i;
                        break;
                    }
                }
                chosen
            };
            let trial: Vec<f32> = points
                .iter()
                .zip(&d2)
                .map(|(p, &d)| d.min(sq_dist(p, &points[next])))
                .collect();
            let potential: f64 = trial.iter().map(|&x| f64::from(x)).sum();
            if best.as_ref().is_none_or(|(bp, _, _)| potential < *bp) {
                best = Some((potential, next, trial));
            }
        }
        let Some((_, next, trial)) = best else { break };
        d2 = trial;
        centroids.push(points[next].clone());
    }
    let dim = points[0].len();
    let mut assign = vec![0usize; points.len()];
    for _ in 0..iters {
        let mut changed = false;
        for (i, p) in points.iter().enumerate() {
            let c = nearest(centroids.iter().map(|c| c.as_slice()), p).unwrap_or(0);
            if c != assign[i] {
                assign[i] = c;
                changed = true;
            }
        }
        let mut sums = vec![vec![0f64; dim]; k];
        let mut counts = vec![0usize; k];
        for (p, &c) in points.iter().zip(&assign) {
            counts[c] += 1;
            for (s, x) in sums[c].iter_mut().zip(p) {
                *s += f64::from(*x);
            }
        }
        for c in 0..k {
            if counts[c] > 0 {
                let n = counts[c] as f64;
                centroids[c] = sums[c].iter().map(|s| (s / n) as f32).collect();
            }
        }
        if !changed {
            break;
        }
    }
    centroids
}

/// Split-conformal threshold over negative similarities (see the module docs).
pub fn conformal_threshold(neg_sims: &[f32], alpha: f64) -> f32 {
    let n = neg_sims.len();
    if n == 0 {
        return NEVER;
    }
    let rank = ((n as f64 + 1.0) * (1.0 - alpha)).ceil() as usize;
    if rank > n || rank == 0 {
        return NEVER;
    }
    let mut sorted = neg_sims.to_vec();
    sorted.sort_by(f32::total_cmp);
    sorted[rank - 1].next_up()
}

/// Calibrate from pairs already assigned to the given centroids.
pub fn calibrate(
    pairs: &[LabeledPair],
    centroids: Vec<Vec<f32>>,
    alpha: f64,
    tau_floor: f32,
    version: u32,
) -> Calibration {
    let negs: Vec<f32> = pairs
        .iter()
        .filter(|p| !p.same_answer)
        .map(|p| p.sim)
        .collect();
    let n_neg = negs.len();
    let n_pos = pairs.len() - n_neg;
    let global_tau = conformal_threshold(&negs, alpha).max(tau_floor);
    let taus = centroids
        .into_iter()
        .enumerate()
        .map(|(c, centroid)| {
            let local: Vec<f32> = pairs
                .iter()
                .filter(|p| !p.same_answer && p.cluster == c)
                .map(|p| p.sim)
                .collect();
            let tau = if local.len() >= MIN_NEGATIVES {
                conformal_threshold(&local, alpha).max(tau_floor)
            } else {
                global_tau
            };
            (centroid, tau)
        })
        .collect();
    Calibration {
        alpha,
        tau_floor,
        global_tau,
        taus,
        n_neg,
        n_pos,
        version,
    }
}

/// A labelled pair with the query template embedding, before clustering.
#[derive(Debug, Clone, PartialEq)]
pub struct EmbeddedPair {
    /// Template similarity.
    pub sim: f32,
    /// Whether the answers agree.
    pub same_answer: bool,
    /// Embedding of the query template.
    pub embedding: Vec<f32>,
}

/// Full recalibration: k-means over the distinct query embeddings, then [`calibrate`].
pub fn recalibrate(
    pairs: &[EmbeddedPair],
    alpha: f64,
    tau_floor: f32,
    version: u32,
) -> Calibration {
    let mut distinct: Vec<Vec<f32>> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for p in pairs {
        let key: Vec<u32> = p.embedding.iter().map(|x| x.to_bits()).collect();
        if seen.insert(key) {
            distinct.push(p.embedding.clone());
        }
    }
    let k = cluster_count(distinct.len());
    let centroids = kmeans(&distinct, k, KMEANS_SEED, KMEANS_ITERS);
    let labelled: Vec<LabeledPair> = pairs
        .iter()
        .map(|p| LabeledPair {
            sim: p.sim,
            same_answer: p.same_answer,
            cluster: nearest(centroids.iter().map(|c| c.as_slice()), &p.embedding).unwrap_or(0),
        })
        .collect();
    calibrate(&labelled, centroids, alpha, tau_floor, version)
}

/// Wilson score interval for a binomial proportion (95% when `z = 1.96`).
pub fn wilson(successes: u64, trials: u64, z: f64) -> (f64, f64, f64) {
    if trials == 0 {
        return (0.0, 0.0, 1.0);
    }
    let n = trials as f64;
    let p = successes as f64 / n;
    let z2 = z * z;
    let denom = 1.0 + z2 / n;
    let centre = (p + z2 / (2.0 * n)) / denom;
    let half = z * ((p * (1.0 - p) / n + z2 / (4.0 * n * n)).sqrt()) / denom;
    (p, (centre - half).max(0.0), (centre + half).min(1.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quantile_rank_and_never() {
        let sims: Vec<f32> = (1..=99).map(|i| i as f32 / 100.0).collect();
        // n = 99, α = 0.01 → rank ⌈100 · 0.99⌉ = 99 → the largest value.
        assert_eq!(conformal_threshold(&sims, 0.01), 0.99f32.next_up());
        // n = 50 is too few for α = 0.01.
        assert_eq!(conformal_threshold(&sims[..50], 0.01), NEVER);
        assert_eq!(conformal_threshold(&[], 0.1), NEVER);
        // α = 0.1, n = 99 → rank 90.
        assert_eq!(conformal_threshold(&sims, 0.1), 0.90f32.next_up());
    }

    #[test]
    fn floor_and_fallback() {
        let mut pairs = Vec::new();
        for i in 0..200 {
            pairs.push(LabeledPair {
                sim: 0.3 + i as f32 / 1000.0,
                same_answer: false,
                cluster: 0,
            });
        }
        for i in 0..10 {
            pairs.push(LabeledPair {
                sim: 0.95 + i as f32 / 1000.0,
                same_answer: false,
                cluster: 1,
            });
        }
        let cal = calibrate(&pairs, vec![vec![1.0, 0.0], vec![0.0, 1.0]], 0.05, 0.8, 1);
        assert_eq!(cal.taus[0].1, 0.8, "floor applies");
        assert_eq!(
            cal.taus[1].1, cal.global_tau,
            "small cluster falls back to global"
        );
        assert!(cal.global_tau >= 0.8);
        assert_eq!(cal.n_neg, 210);
        assert!(cal.is_hit(true, 0.85, &[1.0, 0.0]));
        assert!(!cal.is_hit(false, 0.99, &[1.0, 0.0]));
    }

    #[test]
    fn kmeans_separates_blobs_deterministically() {
        let mut rng = Rng::new(3);
        let mut pts = Vec::new();
        for c in [[5.0f32, 0.0], [0.0, 5.0], [-5.0, -5.0]] {
            for _ in 0..50 {
                pts.push(vec![
                    c[0] + rng.normal() as f32 * 0.3,
                    c[1] + rng.normal() as f32 * 0.3,
                ]);
            }
        }
        let a = kmeans(&pts, 3, KMEANS_SEED, KMEANS_ITERS);
        let b = kmeans(&pts, 3, KMEANS_SEED, KMEANS_ITERS);
        assert_eq!(a, b);
        let mut xs: Vec<i32> = a.iter().map(|c| c[0].round() as i32).collect();
        xs.sort();
        assert_eq!(xs, vec![-5, 0, 5]);
        assert_eq!(cluster_count(4000), 63);
        assert_eq!(cluster_count(1_000_000), 64);
    }

    #[test]
    fn calibration_round_trips_as_json() {
        let pairs: Vec<LabeledPair> = (0..120)
            .map(|i| LabeledPair {
                sim: i as f32 / 130.0,
                same_answer: i % 3 == 0,
                cluster: 0,
            })
            .collect();
        let cal = calibrate(&pairs, vec![vec![0.5, 0.25]], 0.05, 0.1, 7);
        let json = serde_json::to_string(&cal).unwrap();
        let back: Calibration = serde_json::from_str(&json).unwrap();
        assert_eq!(back, cal);
    }

    #[test]
    fn wilson_interval() {
        let (p, lo, hi) = wilson(5, 100, 1.96);
        assert!((p - 0.05).abs() < 1e-12);
        assert!(
            lo > 0.02 && lo < 0.03 && hi > 0.11 && hi < 0.12,
            "{lo} {hi}"
        );
        assert_eq!(wilson(0, 0, 1.96), (0.0, 0.0, 1.0));
    }
}
