//! A flat, exact cosine index over L2-normalised vectors.
//!
//! Vectors live in one contiguous `Vec<f32>`. Next to it the index keeps an 8-bit copy of
//! every vector (one scale per vector) and the exact L2 norm of its quantisation error.
//! A query is answered in two passes, and the answer is still **exact**:
//!
//! 1. Scan the 8-bit copy (a quarter of the memory traffic) to get an approximate score
//!    `â` and a guaranteed error bound `β` for every candidate, so `â − β ≤ q·x ≤ â + β`.
//! 2. Let `L` be the k-th largest lower bound `â − β`. Any vector whose upper bound
//!    `â + β` is below `L` cannot be in the top k. Rescore the rest in full `f32`.
//!
//! The bound follows from `x = x̃ + e_x` and `q = q̃ + e_q`:
//! `|q·x − q̃·x̃| = |q·e_x + e_q·x̃| ≤ ‖q‖‖e_x‖ + ‖e_q‖‖x̃‖`, by Cauchy–Schwarz. A small
//! relative slack covers floating-point rounding in the scores.

use std::collections::HashMap;

use crate::embed::dot;

/// Behind a trait so an approximate index can be added later without touching callers.
pub trait VectorIndex {
    /// Insert or replace a vector; returns false (and does nothing) on a dimension mismatch.
    fn insert(&mut self, id: u64, namespace: u64, vector: &[f32]) -> bool;
    /// Remove a vector; returns whether it existed.
    fn remove(&mut self, id: u64) -> bool;
    /// The `k` most similar vectors in `filter` (or everywhere), best first.
    fn top_k(&self, query: &[f32], k: usize, filter: Option<u64>) -> Vec<(u64, f32)>;
    /// Number of vectors.
    fn len(&self) -> usize;
    /// True when empty.
    fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Flat exact index with an 8-bit pre-filter.
#[derive(Debug, Clone)]
pub struct FlatIndex {
    dim: usize,
    data: Vec<f32>,
    codes: Vec<i8>,
    scales: Vec<f32>,
    err: Vec<f32>,
    ids: Vec<u64>,
    namespaces: Vec<u64>,
    pos: HashMap<u64, usize>,
}

fn quantize(v: &[f32], out: &mut Vec<i8>) -> (f32, f32) {
    let max = v.iter().fold(0f32, |m, x| m.max(x.abs()));
    let scale = if max > 0.0 { max / 127.0 } else { 1.0 };
    let mut err2 = 0f32;
    for &x in v {
        let q = (x / scale).round().clamp(-127.0, 127.0);
        let e = x - q * scale;
        err2 += e * e;
        out.push(q as i8);
    }
    (scale, err2.sqrt())
}

/// Integer dot product in 32 independent lanes (autovectorises to widening multiply-adds).
#[inline(always)]
fn dot_i8(a: &[i8], b: &[i8]) -> i32 {
    let n = a.len().min(b.len());
    let (ca, ra) = a[..n].as_chunks::<32>();
    let (cb, rb) = b[..n].as_chunks::<32>();
    let mut acc = [0i32; 32];
    for (x, y) in ca.iter().zip(cb) {
        for i in 0..32 {
            acc[i] += i32::from(x[i]) * i32::from(y[i]);
        }
    }
    let mut s: i32 = acc.iter().sum();
    for (x, y) in ra.iter().zip(rb) {
        s += i32::from(*x) * i32::from(*y);
    }
    s
}

impl FlatIndex {
    /// Empty index for vectors of `dim` dimensions.
    pub fn new(dim: usize) -> Self {
        FlatIndex {
            dim,
            data: Vec::new(),
            codes: Vec::new(),
            scales: Vec::new(),
            err: Vec::new(),
            ids: Vec::new(),
            namespaces: Vec::new(),
            pos: HashMap::new(),
        }
    }

    /// Dimension.
    pub fn dim(&self) -> usize {
        self.dim
    }

    /// Exact `f32` vector of an id.
    pub fn vector(&self, id: u64) -> Option<&[f32]> {
        let i = *self.pos.get(&id)?;
        Some(&self.data[i * self.dim..(i + 1) * self.dim])
    }

    /// Namespace of an id.
    pub fn namespace_of(&self, id: u64) -> Option<u64> {
        self.pos.get(&id).map(|&i| self.namespaces[i])
    }

    /// Ids in a namespace (unordered).
    pub fn ids_in(&self, namespace: u64) -> Vec<u64> {
        self.ids
            .iter()
            .zip(&self.namespaces)
            .filter(|(_, ns)| **ns == namespace)
            .map(|(id, _)| *id)
            .collect()
    }

    /// Brute-force reference search in `f32`, used by tests and benchmarks.
    pub fn top_k_naive(&self, query: &[f32], k: usize, filter: Option<u64>) -> Vec<(u64, f32)> {
        let mut all: Vec<(u64, f32)> = (0..self.ids.len())
            .filter(|&i| filter.is_none_or(|f| self.namespaces[i] == f))
            .map(|i| {
                (
                    self.ids[i],
                    dot(query, &self.data[i * self.dim..(i + 1) * self.dim]),
                )
            })
            .collect();
        sort_hits(&mut all);
        all.truncate(k);
        all
    }
}

/// Inputs of the first (8-bit) pass.
struct Scan<'a> {
    codes: &'a [i8],
    scales: &'a [f32],
    err: &'a [f32],
    namespaces: &'a [u64],
    qcodes: &'a [i8],
    qscale: f32,
    qnorm: f32,
    qerr: f32,
    filter: Option<u64>,
    dim: usize,
}

impl Scan<'_> {
    /// Run the pass with the fastest kernel this CPU supports.
    fn run(&self) -> Vec<(u32, f32, f32)> {
        #[cfg(target_arch = "x86_64")]
        if std::is_x86_feature_detected!("avx2") {
            // SAFETY: `scan_avx2` only requires AVX2, whose presence was checked at runtime
            // on the line above. It runs the same safe kernel as `scan_portable`; the test
            // `avx2_and_portable_kernels_agree` checks both give identical results.
            #[allow(unsafe_code)]
            return unsafe { self.scan_avx2() };
        }
        self.scan_portable()
    }

    #[cfg(target_arch = "x86_64")]
    #[target_feature(enable = "avx2")]
    fn scan_avx2(&self) -> Vec<(u32, f32, f32)> {
        self.kernel()
    }

    fn scan_portable(&self) -> Vec<(u32, f32, f32)> {
        self.kernel()
    }

    #[inline(always)]
    fn kernel(&self) -> Vec<(u32, f32, f32)> {
        let d = self.dim;
        let mut out = Vec::with_capacity(self.scales.len());
        for i in 0..self.scales.len() {
            if self.filter.is_some_and(|f| self.namespaces[i] != f) {
                continue;
            }
            let raw = dot_i8(self.qcodes, &self.codes[i * d..(i + 1) * d]);
            let s = raw as f32 * self.qscale * self.scales[i];
            let xnorm = 1.0 + self.err[i];
            let bound = self.qnorm * self.err[i] + self.qerr * xnorm;
            let slack = 1e-4 * (1.0 + s.abs());
            out.push((i as u32, s, bound + slack));
        }
        out
    }
}

fn sort_hits(v: &mut [(u64, f32)]) {
    v.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
}

impl VectorIndex for FlatIndex {
    fn insert(&mut self, id: u64, namespace: u64, vector: &[f32]) -> bool {
        if vector.len() != self.dim {
            return false;
        }
        self.remove(id);
        self.data.extend_from_slice(vector);
        let (scale, err) = quantize(vector, &mut self.codes);
        self.scales.push(scale);
        self.err.push(err);
        self.ids.push(id);
        self.namespaces.push(namespace);
        self.pos.insert(id, self.ids.len() - 1);
        true
    }

    fn remove(&mut self, id: u64) -> bool {
        let Some(i) = self.pos.remove(&id) else {
            return false;
        };
        let last = self.ids.len() - 1;
        let d = self.dim;
        if i != last {
            self.data.copy_within(last * d..(last + 1) * d, i * d);
            self.codes.copy_within(last * d..(last + 1) * d, i * d);
            self.scales[i] = self.scales[last];
            self.err[i] = self.err[last];
            self.ids[i] = self.ids[last];
            self.namespaces[i] = self.namespaces[last];
            self.pos.insert(self.ids[i], i);
        }
        self.data.truncate(last * d);
        self.codes.truncate(last * d);
        self.scales.pop();
        self.err.pop();
        self.ids.pop();
        self.namespaces.pop();
        true
    }

    fn top_k(&self, query: &[f32], k: usize, filter: Option<u64>) -> Vec<(u64, f32)> {
        if k == 0 || self.ids.is_empty() || query.len() != self.dim {
            return Vec::new();
        }
        let d = self.dim;
        let mut qcodes = Vec::with_capacity(d);
        let (qscale, qerr) = quantize(query, &mut qcodes);
        let qnorm = dot(query, query).sqrt();
        // Pass 1: approximate scores with guaranteed bounds.
        let scan = Scan {
            codes: &self.codes,
            scales: &self.scales,
            err: &self.err,
            namespaces: &self.namespaces,
            qcodes: &qcodes,
            qscale,
            qnorm,
            qerr,
            filter,
            dim: d,
        };
        let approx = scan.run();
        if approx.is_empty() {
            return Vec::new();
        }
        let kk = k.min(approx.len());
        let mut lows: Vec<f32> = approx.iter().map(|(_, s, b)| s - b).collect();
        let (_, kth, _) = lows.select_nth_unstable_by(kk - 1, |a, b| b.total_cmp(a));
        let floor = *kth;
        // Pass 2: exact rescoring of every candidate that could still be in the top k.
        let mut exact: Vec<(u64, f32)> = approx
            .iter()
            .filter(|(_, s, b)| s + b >= floor)
            .map(|&(i, _, _)| {
                let i = i as usize;
                (self.ids[i], dot(query, &self.data[i * d..(i + 1) * d]))
            })
            .collect();
        sort_hits(&mut exact);
        exact.truncate(kk);
        exact
    }

    fn len(&self) -> usize {
        self.ids.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::embed::normalize;
    use crate::rng::Rng;

    fn random_unit(rng: &mut Rng, d: usize) -> Vec<f32> {
        let mut v: Vec<f32> = (0..d).map(|_| rng.normal() as f32).collect();
        normalize(&mut v);
        v
    }

    #[test]
    fn exact_against_brute_force() {
        let mut rng = Rng::new(1);
        let d = 64;
        let mut idx = FlatIndex::new(d);
        // Clustered data: many near-ties stress the pruning bound.
        let centers: Vec<Vec<f32>> = (0..5).map(|_| random_unit(&mut rng, d)).collect();
        for id in 0..2000u64 {
            let c = &centers[rng.below(5)];
            let mut v: Vec<f32> = c.iter().map(|x| x + 0.05 * rng.normal() as f32).collect();
            normalize(&mut v);
            idx.insert(id, id % 3, &v);
        }
        for _ in 0..100 {
            let c = &centers[rng.below(5)];
            let mut q: Vec<f32> = c.iter().map(|x| x + 0.05 * rng.normal() as f32).collect();
            normalize(&mut q);
            for filter in [None, Some(1)] {
                let fast = idx.top_k(&q, 8, filter);
                let slow = idx.top_k_naive(&q, 8, filter);
                assert_eq!(
                    fast.iter().map(|x| x.0).collect::<Vec<_>>(),
                    slow.iter().map(|x| x.0).collect::<Vec<_>>()
                );
            }
        }
    }

    #[test]
    fn insert_replace_remove_and_filter() {
        let mut idx = FlatIndex::new(4);
        idx.insert(1, 10, &[1.0, 0.0, 0.0, 0.0]);
        idx.insert(2, 10, &[0.0, 1.0, 0.0, 0.0]);
        idx.insert(3, 20, &[1.0, 0.0, 0.0, 0.0]);
        assert_eq!(idx.len(), 3);
        let q = [1.0, 0.0, 0.0, 0.0];
        assert_eq!(idx.top_k(&q, 1, Some(10))[0].0, 1);
        assert_eq!(idx.top_k(&q, 1, Some(20))[0].0, 3);
        assert_eq!(
            idx.top_k(&q, 2, None)
                .iter()
                .map(|x| x.0)
                .collect::<Vec<_>>(),
            vec![1, 3]
        );
        idx.insert(1, 10, &[0.0, 0.0, 1.0, 0.0]);
        assert_eq!(idx.len(), 3);
        let top = idx.top_k(&q, 2, Some(10));
        assert_eq!(top.len(), 2);
        assert!(top.iter().all(|x| x.1.abs() < 1e-6));
        assert!(!idx.insert(9, 10, &[1.0, 0.0]));
        assert!(idx.remove(3));
        assert!(!idx.remove(3));
        assert!(idx.top_k(&q, 5, Some(20)).is_empty());
        assert_eq!(idx.vector(2), Some(&[0.0, 1.0, 0.0, 0.0][..]));
        assert_eq!(idx.namespace_of(1), Some(10));
        let mut ids = idx.ids_in(10);
        ids.sort();
        assert_eq!(ids, vec![1, 2]);
    }

    #[test]
    fn avx2_and_portable_kernels_agree() {
        let mut rng = Rng::new(5);
        let d = 96;
        let mut idx = FlatIndex::new(d);
        for id in 0..500u64 {
            idx.insert(id, id % 2, &random_unit(&mut rng, d));
        }
        let q = random_unit(&mut rng, d);
        let mut qcodes = Vec::new();
        let (qscale, qerr) = quantize(&q, &mut qcodes);
        for filter in [None, Some(0)] {
            let scan = Scan {
                codes: &idx.codes,
                scales: &idx.scales,
                err: &idx.err,
                namespaces: &idx.namespaces,
                qcodes: &qcodes,
                qscale,
                qnorm: 1.0,
                qerr,
                filter,
                dim: d,
            };
            assert_eq!(scan.run(), scan.scan_portable());
        }
    }

    #[test]
    fn i8_dot_is_exact_integer_math() {
        let a: Vec<i8> = (0..70).map(|i| (i % 255 - 127) as i8).collect();
        let b: Vec<i8> = (0..70).map(|i| (127 - (i * 3) % 255) as i8).collect();
        let naive: i32 = a
            .iter()
            .zip(&b)
            .map(|(x, y)| i32::from(*x) * i32::from(*y))
            .sum();
        assert_eq!(dot_i8(&a, &b), naive);
    }
}
