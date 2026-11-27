//! The benchmark behind every number on the site and in the README.
//!
//! Everything in `bench.json`, `constellation.json` and `corpus.json` is a deterministic
//! function of fixed seeds, so two runs produce byte-identical files. Wall-clock latency
//! cannot be reproducible, so it is written to a separate `latency.json`.

use std::collections::HashMap;
use std::path::Path;
use std::time::Instant;

use anyhow::{Context, Result};
use mnemosyne_core::cache::{Engine, EntryMeta};
use mnemosyne_core::conformal::{recalibrate, wilson, Calibration, EmbeddedPair};
use mnemosyne_core::corpus::{
    labelled_pairs, slot_negatives, template_prompts, Extra, Prompt, COUNTRIES, FRAMES, N_INTENTS,
    TOPICS,
};
use mnemosyne_core::embed::{dot, Embedder, HashEmbedder};
use mnemosyne_core::rng::Rng;
use mnemosyne_core::slots::SlotKey;
use mnemosyne_core::template::analyze;
use serde_json::{json, Value};

/// Benchmark sizes.
#[derive(Debug, Clone, Copy)]
pub struct Sizes {
    /// Labelled pairs for calibration.
    pub calibration_pairs: usize,
    /// Labelled pairs for testing.
    pub test_pairs: usize,
    /// Queries in the traffic simulation.
    pub stream_queries: usize,
    /// Points in the constellation.
    pub constellation: usize,
}

impl Sizes {
    /// The published sizes.
    pub const FULL: Sizes = Sizes {
        calibration_pairs: 20_000,
        test_pairs: 20_000,
        stream_queries: 10_000,
        constellation: 2_000,
    };
    /// Small sizes for tests.
    pub const QUICK: Sizes = Sizes {
        calibration_pairs: 3_000,
        test_pairs: 3_000,
        stream_queries: 600,
        constellation: 200,
    };
}

/// The alphas reported.
pub const ALPHAS: [f64; 3] = [0.05, 0.01, 0.001];
/// The fixed-threshold baseline.
pub const FIXED_TAU: f32 = 0.90;
/// Similarity floor.
pub const TAU_FLOOR: f32 = 0.80;

fn r4(x: f64) -> f64 {
    (x * 1e4).round() / 1e4
}

fn r6(x: f64) -> f64 {
    (x * 1e6).round() / 1e6
}

/// Template embeddings (slot-aware) and raw-text embeddings (the "no slots" baseline).
pub struct Space {
    /// Embedder over templates.
    pub templates: HashEmbedder,
    /// Embedder over raw prompts.
    pub raw: HashEmbedder,
    cache: HashMap<(u16, u8), Vec<f32>>,
    raw_cache: HashMap<Prompt, Vec<f32>>,
}

impl Space {
    /// Learn idf over every distinct template, and over a fixed sample of raw prompts.
    pub fn new() -> Self {
        let mut templates = HashEmbedder::default();
        let prompts = template_prompts();
        for p in &prompts {
            templates.observe(&analyze(&p.text()).text);
        }
        let cache = prompts
            .iter()
            .map(|p| {
                (
                    (p.intent, p.frame),
                    templates.embed(&analyze(&p.text()).text),
                )
            })
            .collect();
        let mut raw = HashEmbedder::default();
        let mut rng = Rng::new(0x5241_5721);
        for _ in 0..5_000 {
            raw.observe(&raw_text(&Prompt::random(&mut rng)));
        }
        Space {
            templates,
            raw,
            cache,
            raw_cache: HashMap::new(),
        }
    }

    /// Template vector of a prompt.
    pub fn template_vec(&self, p: &Prompt) -> &[f32] {
        &self.cache[&(p.intent, p.frame)]
    }

    /// Raw-text vector of a prompt.
    pub fn raw_vec(&mut self, p: &Prompt) -> Vec<f32> {
        if let Some(v) = self.raw_cache.get(p) {
            return v.clone();
        }
        let v = self.raw.embed(&raw_text(p));
        self.raw_cache.insert(*p, v.clone());
        v
    }
}

impl Default for Space {
    fn default() -> Self {
        Space::new()
    }
}

fn raw_text(p: &Prompt) -> String {
    mnemosyne_core::normalize::normalize(&p.text()).lower
}

fn slot_pairs(space: &Space, pairs: &[(Prompt, Prompt)]) -> Vec<EmbeddedPair> {
    pairs
        .iter()
        .map(|(a, b)| EmbeddedPair {
            sim: dot(space.template_vec(a), space.template_vec(b)),
            same_answer: a.answer_key() == b.answer_key(),
            embedding: space.template_vec(a).to_vec(),
        })
        .collect()
}

fn raw_pairs(space: &mut Space, pairs: &[(Prompt, Prompt)]) -> Vec<EmbeddedPair> {
    pairs
        .iter()
        .map(|(a, b)| {
            let (va, vb) = (space.raw_vec(a), space.raw_vec(b));
            EmbeddedPair {
                sim: dot(&va, &vb),
                same_answer: a.answer_key() == b.answer_key(),
                embedding: va,
            }
        })
        .collect()
}

/// False-hit rate on negatives and hit rate on positives at a decision rule.
fn evaluate(test: &[EmbeddedPair], tau: impl Fn(&EmbeddedPair) -> f32) -> Value {
    let neg: Vec<&EmbeddedPair> = test.iter().filter(|p| !p.same_answer).collect();
    let pos: Vec<&EmbeddedPair> = test.iter().filter(|p| p.same_answer).collect();
    let fh = neg.iter().filter(|p| p.sim >= tau(p)).count() as u64;
    let th = pos.iter().filter(|p| p.sim >= tau(p)).count() as u64;
    let (rate, lo, hi) = wilson(fh, neg.len() as u64, 1.96);
    json!({
        "false_hit_rate": r6(rate),
        "false_hit_ci95": [r6(lo), r6(hi)],
        "false_hits": fh,
        "negatives": neg.len(),
        "paraphrase_recall": r4(th as f64 / pos.len().max(1) as f64),
        "positives": pos.len(),
    })
}

fn with_calibration(mut v: Value, cal: &Calibration) -> Value {
    let finite: Vec<f64> = cal
        .taus
        .iter()
        .map(|t| f64::from(t.1))
        .filter(|t| *t <= 1.0)
        .collect();
    v["alpha"] = json!(cal.alpha);
    v["regions"] = json!(cal.taus.len());
    v["regions_never_hit"] = json!(cal.taus.len() - finite.len());
    v["global_tau"] = json!(r4(f64::from(cal.global_tau)));
    v["median_region_tau"] = json!(median(&finite).map(r4));
    v
}

fn median(v: &[f64]) -> Option<f64> {
    if v.is_empty() {
        return None;
    }
    let mut s = v.to_vec();
    s.sort_by(f64::total_cmp);
    Some(s[s.len() / 2])
}

/// One simulated deployment over a query stream.
struct StreamResult {
    hits: u64,
    false_hits: u64,
    answerable: u64,
    /// Lookups whose best equal-slot candidate has a different answer.
    negative_lookups: u64,
    latencies_ms: Vec<f64>,
    /// Shadow labels: every lookup whose best equal-slot candidate is above the floor.
    labels: Vec<EmbeddedPair>,
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Slots,
    NoSlots,
}

/// Zipf-distributed questions, asked with a skewed choice of wording.
pub fn query_stream(seed: u64, n: usize) -> Vec<Prompt> {
    let mut rng = Rng::new(seed);
    let pool: Vec<Prompt> = (0..3_000).map(|_| Prompt::random(&mut rng)).collect();
    let weights: Vec<f64> = (1..=pool.len())
        .map(|r| 1.0 / (r as f64).powf(1.1))
        .collect();
    let total: f64 = weights.iter().sum();
    let mut cdf = Vec::with_capacity(weights.len());
    let mut acc = 0.0;
    for w in &weights {
        acc += w / total;
        cdf.push(acc);
    }
    let frame_cdf = [0.40, 0.60, 0.72, 0.82, 0.91, 1.0];
    (0..n)
        .map(|_| {
            let u = rng.next_f64();
            let i = cdf.partition_point(|c| *c < u).min(pool.len() - 1);
            let f = rng.next_f64();
            let frame = frame_cdf
                .iter()
                .position(|c| f < *c)
                .unwrap_or(FRAMES.len() - 1) as u8;
            Prompt { frame, ..pool[i] }
        })
        .collect()
}

/// Like [`query_stream`], but the question pool comes from `pool_seed` and the draws from
/// `draw_seed`: several tenants then share what is popular while asking in their own order.
pub fn shared_pool_stream(pool_seed: u64, draw_seed: u64, n: usize) -> Vec<Prompt> {
    let mut pool_rng = Rng::new(pool_seed);
    let pool: Vec<Prompt> = (0..3_000).map(|_| Prompt::random(&mut pool_rng)).collect();
    let mut rng = Rng::new(draw_seed);
    let weights: Vec<f64> = (1..=pool.len())
        .map(|r| 1.0 / (r as f64).powf(1.1))
        .collect();
    let total: f64 = weights.iter().sum();
    let mut cdf = Vec::with_capacity(weights.len());
    let mut acc = 0.0;
    for w in &weights {
        acc += w / total;
        cdf.push(acc);
    }
    let frame_cdf = [0.40, 0.60, 0.72, 0.82, 0.91, 1.0];
    (0..n)
        .map(|_| {
            let u = rng.next_f64();
            let i = cdf.partition_point(|c| *c < u).min(pool.len() - 1);
            let f = rng.next_f64();
            let frame = frame_cdf
                .iter()
                .position(|c| f < *c)
                .unwrap_or(FRAMES.len() - 1) as u8;
            Prompt { frame, ..pool[i] }
        })
        .collect()
}

fn simulate(
    space: &mut Space,
    stream: &[Prompt],
    cal: Calibration,
    mode: Mode,
    time_it: bool,
) -> StreamResult {
    let dim = space.templates.dim();
    let mut engine = Engine::new(dim, cal, 8);
    let mut answers: HashMap<u64, (u16, u8, u8)> = HashMap::new();
    let mut seen: std::collections::HashSet<(u16, u8, u8)> = std::collections::HashSet::new();
    let mut res = StreamResult {
        hits: 0,
        false_hits: 0,
        answerable: 0,
        negative_lookups: 0,
        latencies_ms: Vec::new(),
        labels: Vec::new(),
    };
    for (i, q) in stream.iter().enumerate() {
        let started = Instant::now();
        let (slots, vector): (SlotKey, Vec<f32>) = match mode {
            Mode::Slots => {
                let t = analyze(&q.text());
                let v = if time_it {
                    space.templates.embed(&t.text)
                } else {
                    space.template_vec(q).to_vec()
                };
                (t.slots.key(), v)
            }
            Mode::NoSlots => (Vec::new(), space.raw_vec(q)),
        };
        let lookup = engine.lookup(&[1], &slots, &vector, 1);
        if time_it {
            res.latencies_ms
                .push(started.elapsed().as_secs_f64() * 1000.0);
        }
        if seen.contains(&q.answer_key()) {
            res.answerable += 1;
        }
        if let Some((best, sim)) = lookup.best_equal {
            let same = answers.get(&best) == Some(&q.answer_key());
            if !same {
                res.negative_lookups += 1;
            }
            if sim >= TAU_FLOOR {
                res.labels.push(EmbeddedPair {
                    sim,
                    same_answer: same,
                    embedding: vector.clone(),
                });
            }
        }
        match lookup.hit {
            Some((id, _)) => {
                res.hits += 1;
                if answers.get(&id) != Some(&q.answer_key()) {
                    res.false_hits += 1;
                }
            }
            None => {
                let id = i as u64 + 1;
                let meta = EntryMeta {
                    id,
                    tenant: "t".into(),
                    namespace: 1,
                    template: String::new(),
                    slots,
                    created: 0,
                    expires: u64::MAX,
                    shared: false,
                };
                engine.insert(meta, &vector);
                answers.insert(id, q.answer_key());
                seen.insert(q.answer_key());
            }
        }
    }
    res
}

fn stream_json(name: &str, r: &StreamResult, n: usize) -> Value {
    let (rate, lo, hi) = wilson(r.false_hits, r.negative_lookups, 1.96);
    json!({
        "false_hit_rate_per_negative_lookup": r6(rate),
        "false_hit_rate_ci95": [r6(lo), r6(hi)],
        "negative_lookups": r.negative_lookups,
        "name": name,
        "hit_rate": r4(r.hits as f64 / n as f64),
        "hits": r.hits,
        "false_hits": r.false_hits,
        "false_hits_per_1000_queries": r4(r.false_hits as f64 * 1000.0 / n as f64),
        "share_of_hits_that_are_wrong": r4(if r.hits == 0 { 0.0 } else { r.false_hits as f64 / r.hits as f64 }),
        "answer_already_cached_rate": r4(r.answerable as f64 / n as f64),
    })
}

fn fixed(tau: f32) -> Calibration {
    Calibration::initial(0.0, tau, 0.0)
}

/// Run the benchmark; returns `(bench, constellation, corpus, latency)` documents.
pub fn run(sizes: Sizes) -> (Value, Value, Value, Value) {
    let mut space = Space::new();
    let cal_pairs = labelled_pairs(0xB0, sizes.calibration_pairs);
    let test_pairs = labelled_pairs(0xB1, sizes.test_pairs);
    let cal_set = slot_pairs(&space, &cal_pairs);
    let test_set = slot_pairs(&space, &test_pairs);

    let mut guarantee = Vec::new();
    let mut calibrations = Vec::new();
    for &alpha in &ALPHAS {
        let cal = recalibrate(&cal_set, alpha, TAU_FLOOR, 1);
        let v = evaluate(&test_set, |p| cal.tau_for(&p.embedding));
        guarantee.push(with_calibration(v, &cal));
        calibrations.push(cal);
    }
    let fixed_slots = evaluate(&test_set, |_| FIXED_TAU);

    // No slots: raw prompts, so pairs that differ only in a value are negatives too.
    let mut cal_raw_pairs = cal_pairs.clone();
    cal_raw_pairs.extend(slot_negatives(0xB2, sizes.calibration_pairs / 2));
    let mut test_raw_pairs = test_pairs.clone();
    test_raw_pairs.extend(slot_negatives(0xB3, sizes.test_pairs / 2));
    let cal_raw = raw_pairs(&mut space, &cal_raw_pairs);
    let test_raw = raw_pairs(&mut space, &test_raw_pairs);
    let fixed_raw = evaluate(&test_raw, |_| FIXED_TAU);
    let mut raw_conformal = Vec::new();
    for &alpha in &ALPHAS {
        let cal = recalibrate(&cal_raw, alpha, TAU_FLOOR, 1);
        raw_conformal.push(with_calibration(
            evaluate(&test_raw, |p| cal.tau_for(&p.embedding)),
            &cal,
        ));
    }

    // Traffic simulation.
    let stream = query_stream(0x5EED, sizes.stream_queries);
    let n = stream.len();
    let mut configs = Vec::new();
    for (alpha, cal) in ALPHAS.iter().zip(&calibrations) {
        let r = simulate(&mut space, &stream, cal.clone(), Mode::Slots, false);
        configs.push(stream_json(
            &format!("slots + conformal from random pairs (alpha = {alpha})"),
            &r,
            n,
        ));
    }
    let r = simulate(&mut space, &stream, fixed(FIXED_TAU), Mode::Slots, false);
    configs.push(stream_json("slots + fixed threshold 0.90", &r, n));
    let r = simulate(&mut space, &stream, fixed(FIXED_TAU), Mode::NoSlots, false);
    configs.push(stream_json("no slots + fixed threshold 0.90", &r, n));
    let raw_cal = recalibrate(&cal_raw, 0.01, TAU_FLOOR, 1);
    let r = simulate(&mut space, &stream, raw_cal, Mode::NoSlots, false);
    configs.push(stream_json(
        "no slots + conformal from random pairs (alpha = 0.01)",
        &r,
        n,
    ));

    // Deployment: label a first stream the way the shadow sampler does, calibrate on those
    // labels, then serve an independent second stream from the same traffic distribution.
    let label_stream = query_stream(0x1ABE1, sizes.stream_queries * 5);
    let warmup = simulate(
        &mut space,
        &label_stream,
        fixed(TAU_FLOOR),
        Mode::Slots,
        false,
    );
    let live = query_stream(0x5EEE, sizes.stream_queries);
    let mut deployment = Vec::new();
    let mut deployed = fixed(FIXED_TAU);
    for &alpha in &ALPHAS {
        let cal = recalibrate(&warmup.labels, alpha, TAU_FLOOR, 1);
        if alpha == 0.01 {
            deployed = cal.clone();
        }
        let r = simulate(&mut space, &live, cal.clone(), Mode::Slots, false);
        let mut v = stream_json(
            &format!("slots + conformal from shadow labels (alpha = {alpha})"),
            &r,
            live.len(),
        );
        v["alpha"] = json!(alpha);
        v["labels"] = json!(warmup.labels.len());
        v["label_negatives"] = json!(cal.n_neg);
        v["global_tau"] = json!(r4(f64::from(cal.global_tau)));
        v["regions"] = json!(cal.taus.len());
        v["regions_never_hit"] = json!(cal.taus.iter().filter(|t| t.1 > 1.0).count());
        deployment.push(v);
    }
    let r = simulate(&mut space, &live, fixed(FIXED_TAU), Mode::Slots, false);
    deployment.push(stream_json("slots + fixed threshold 0.90", &r, live.len()));
    let r = simulate(&mut space, &live, fixed(FIXED_TAU), Mode::NoSlots, false);
    deployment.push(stream_json(
        "no slots + fixed threshold 0.90",
        &r,
        live.len(),
    ));

    let sharing = sharing_section(&space, &deployed, sizes.stream_queries / 5);
    let immune = immune_section(sizes.stream_queries / 3);

    let timed = simulate(
        &mut space,
        &stream,
        calibrations[1].clone(),
        Mode::Slots,
        true,
    );
    let mut lat = timed.latencies_ms.clone();
    lat.sort_by(f64::total_cmp);
    let q = |p: f64| {
        lat.get(((lat.len() as f64 - 1.0) * p).round() as usize)
            .copied()
            .unwrap_or(0.0)
    };
    let latency = json!({
        "what": "added latency per request: slot extraction, template, embedding and exact top-8 lookup",
        "queries": lat.len(),
        "p50_ms": r4(q(0.5)),
        "p99_ms": r4(q(0.99)),
        "max_ms": r4(q(1.0)),
        "note": "measured on the machine that ran the benchmark; not reproducible bit for bit",
    });

    let bench = json!({
        "command": "mnemosyne bench",
        "schema": 1,
        "corpus": {
            "intents": N_INTENTS, "paraphrase_frames": FRAMES.len(), "countries": COUNTRIES.len(),
            "topics": TOPICS.len(), "calibration_pairs": cal_set.len(), "test_pairs": test_set.len(),
            "seeds": { "calibration": "0xB0", "test": "0xB1", "stream": "0x5EED" },
        },
        "embedder": { "kind": "hash", "dim": space.templates.dim() },
        "tau_floor": TAU_FLOOR,
        "guarantee": guarantee,
        "baselines": {
            "slots_fixed_0_90": fixed_slots,
            "no_slots_fixed_0_90": fixed_raw,
            "no_slots_conformal": raw_conformal,
        },
        "stream": { "queries": n, "zipf_exponent": 1.1, "distinct_questions": 3000, "configs": configs },
        "sharing": sharing,
        "immune": immune,
        "deployment": {
            "what": "thresholds calibrated on shadow labels from one traffic stream, measured on an independent stream",
            "label_stream_seed": "0x1ABE1", "label_queries": label_stream.len(), "live_stream_seed": "0x5EEE", "queries": live.len(), "configs": deployment,
        },
    });
    let constellation = constellation(&space, &calibrations[1], sizes.constellation);
    let corpus = playground_corpus(&calibrations[1]);
    (bench, constellation, corpus, latency)
}

/// Multi-tenant simulation: private caches only, then crowd-proven sharing with k tenants.
fn sharing_section(space: &Space, cal: &Calibration, per_tenant: usize) -> Value {
    use mnemosyne_core::promotion::{MemoryBackend, PromotionKey, PromotionTable, Visibility};
    let tenants = 12usize;
    let streams: Vec<Vec<Prompt>> = (0..tenants)
        .map(|t| shared_pool_stream(0x7E4A, 0x7E4A_0000 + t as u64, per_tenant))
        .collect();
    let mut runs = Vec::new();
    for k in [None, Some(2usize), Some(3), Some(5)] {
        let mut engine = Engine::new(space.templates.dim(), cal.clone(), 8);
        let table = PromotionTable::new([0x5A; 32], k.unwrap_or(3));
        let mut backend = MemoryBackend::default();
        let mut answers: HashMap<u64, (u16, u8, u8)> = HashMap::new();
        let (mut private_hits, mut shared_hits, mut false_hits, mut shared_entries) =
            (0u64, 0u64, 0u64, 0u64);
        let mut next_id = 1u64;
        for i in 0..per_tenant {
            for (t, stream) in streams.iter().enumerate() {
                let q = stream[i];
                let t_ns = 100 + t as u64;
                let tpl = analyze(&q.text());
                let slots = tpl.slots.key();
                let v = space.template_vec(&q).to_vec();
                let private = engine.lookup(&[t_ns], &slots, &v, 1).hit;
                let shared = if private.is_none() && k.is_some() {
                    engine.lookup(&[1], &slots, &v, 1).hit
                } else {
                    None
                };
                let served = private.or(shared);
                if let Some((id, _)) = served {
                    if private.is_some() {
                        private_hits += 1;
                    } else {
                        shared_hits += 1;
                    }
                    if answers.get(&id) != Some(&q.answer_key()) {
                        false_hits += 1;
                    }
                    continue;
                }
                let meta = |id: u64, ns: u64, shared: bool| EntryMeta {
                    id,
                    tenant: if shared { "*".into() } else { format!("t{t}") },
                    namespace: ns,
                    template: tpl.text.clone(),
                    slots: slots.clone(),
                    created: 0,
                    expires: u64::MAX,
                    shared,
                };
                engine.insert(meta(next_id, t_ns, false), &v);
                answers.insert(next_id, q.answer_key());
                next_id += 1;
                if k.is_some() {
                    let key = PromotionKey {
                        template: &tpl.text,
                        slots: &slots,
                        model: "m",
                        system_prompt_sha256: "",
                    };
                    let (vis, _) = table.observe(&mut backend, &format!("t{t}"), &key, false);
                    if vis == Visibility::Shared
                        && engine.find_exact(1, &tpl.text, &slots).is_none()
                    {
                        engine.insert(meta(next_id, 1, true), &v);
                        answers.insert(next_id, q.answer_key());
                        next_id += 1;
                        shared_entries += 1;
                    }
                }
            }
        }
        let n = (tenants * per_tenant) as f64;
        runs.push(json!({
            "name": match k { None => "private caches only".to_string(), Some(k) => format!("crowd-proven sharing, k = {k}") },
            "k": k,
            "hit_rate": r4((private_hits + shared_hits) as f64 / n),
            "private_hit_rate": r4(private_hits as f64 / n),
            "shared_hit_rate": r4(shared_hits as f64 / n),
            "shared_entries": shared_entries,
            "false_hits": false_hits,
        }));
    }
    json!({
        "what": "12 tenants drawing their own query streams from one shared question popularity, served round-robin",
        "tenants": tenants,
        "queries_per_tenant": per_tenant,
        "calibration": "deployment calibration at alpha = 0.01",
        "runs": runs,
    })
}

/// The cache immune system on a corpus with a hidden product-tier distinction: the tier word
/// changes the answer but is not a slot, so a fixed 0.80 threshold lets tiers hit each other.
fn immune_section(n: usize) -> Value {
    use mnemosyne_core::immune::Immune;
    use mnemosyne_core::promotion::PromotionTable;
    const TIERS: [&str; 4] = ["basic", "pro", "max", "ultra"];
    const PRODUCTS: [&str; 6] = ["laptop", "phone", "tablet", "camera", "printer", "router"];
    const PLACES: [&str; 5] = ["France", "Spain", "Germany", "Italy", "Japan"];
    let mut rng = Rng::new(0x1111);
    let tiers: Vec<(String, (usize, usize, usize))> = (0..n)
        .map(|_| {
            let (t, p, c) = (rng.below(4), rng.below(6), rng.below(5));
            (
                format!(
                    "What is the monthly price of the {} plan for a {} in {}?",
                    TIERS[t], PRODUCTS[p], PLACES[c]
                ),
                (t, p, c),
            )
        })
        .collect();
    let mut emb = HashEmbedder::default();
    for p in template_prompts() {
        emb.observe(&analyze(&p.text()).text);
    }
    for (q, _) in tiers.iter().take(200) {
        emb.observe(&analyze(q).text);
    }
    // Returns (hits, false hits before each antibody count, antibodies).
    let serve = |queries: &[(String, (usize, usize, usize))], immune: &mut Immune, learn: bool| {
        let mut engine = Engine::new(emb.dim(), fixed(TAU_FLOOR), 8);
        let mut answers: HashMap<u64, (usize, usize, usize)> = HashMap::new();
        let (mut hits, mut antibodies) = (0u64, 0usize);
        let mut by_antibodies = vec![0u64; 6];
        for (i, (q, key)) in queries.iter().enumerate() {
            let t = analyze(q);
            let v = emb.embed(&t.text);
            let hit = {
                let im = &*immune;
                let blocker = |m: &EntryMeta| {
                    im.blocks("t", &t.text, &m.template)
                        .map(|c| format!("LEARNED_{c}"))
                };
                engine
                    .lookup_guarded(&[1], &t.slots.key(), &v, 1, &blocker)
                    .hit
            };
            match hit {
                Some((id, _)) => {
                    hits += 1;
                    if answers.get(&id) != Some(key) {
                        by_antibodies[antibodies.min(5)] += 1;
                        if learn {
                            if let Some(meta) = engine.remove(id) {
                                if immune.learn("t", &t.text, &meta.template, 1).is_some() {
                                    antibodies += 1;
                                }
                            }
                        }
                    }
                }
                None => {
                    let id = i as u64 + 1;
                    let meta = EntryMeta {
                        id,
                        tenant: "t".into(),
                        namespace: 1,
                        template: t.text.clone(),
                        slots: t.slots.key(),
                        created: 0,
                        expires: u64::MAX,
                        shared: false,
                    };
                    engine.insert(meta, &v);
                    answers.insert(id, *key);
                }
            }
        }
        (hits, by_antibodies, antibodies)
    };
    let keys = || PromotionTable::new([7; 32], 3);
    let (_, without, _) = serve(&tiers, &mut Immune::new(keys()), false);
    let mut immune = Immune::new(keys());
    let (_, with, antibodies) = serve(&tiers, &mut immune, true);
    // Unrelated traffic from the main corpus, with and without the learned classes.
    let mut rng = Rng::new(0x3333);
    let pool: Vec<Prompt> = (0..400).map(|_| Prompt::random(&mut rng)).collect();
    let unrelated: Vec<Prompt> = (0..n).map(|_| pool[rng.below(pool.len())]).collect();
    let rate = |im: &Immune| {
        let mut engine = Engine::new(emb.dim(), fixed(TAU_FLOOR), 8);
        let mut hits = 0u64;
        for (i, p) in unrelated.iter().enumerate() {
            let t = analyze(&p.text());
            let v = emb.embed(&t.text);
            let blocker = |m: &EntryMeta| {
                im.blocks("t", &t.text, &m.template)
                    .map(|c| format!("LEARNED_{c}"))
            };
            if engine
                .lookup_guarded(&[1], &t.slots.key(), &v, 1, &blocker)
                .hit
                .is_some()
            {
                hits += 1;
            } else {
                let meta = EntryMeta {
                    id: i as u64 + 1,
                    tenant: "t".into(),
                    namespace: 1,
                    template: t.text.clone(),
                    slots: t.slots.key(),
                    created: 0,
                    expires: u64::MAX,
                    shared: false,
                };
                engine.insert(meta, &v);
            }
        }
        hits as f64 / unrelated.len() as f64
    };
    let before = rate(&Immune::new(keys()));
    let after = rate(&immune);
    json!({
        "what": "a hidden product-tier distinction (basic, pro, max, ultra) under a fixed 0.80 threshold",
        "queries": n,
        "false_hits_without_immunity": without.iter().sum::<u64>(),
        "false_hits_by_antibodies_formed": with,
        "antibodies": antibodies,
        "learned_classes": immune.len(),
        "unrelated_hit_rate_before": r4(before),
        "unrelated_hit_rate_after": r4(after),
    })
}

/// Top-2 principal components by power iteration with deflation (deterministic).
pub fn pca2(points: &[Vec<f32>]) -> Vec<(f64, f64)> {
    let n = points.len();
    if n == 0 {
        return Vec::new();
    }
    let d = points[0].len();
    let mut mean = vec![0f64; d];
    for p in points {
        for (m, x) in mean.iter_mut().zip(p) {
            *m += f64::from(*x) / n as f64;
        }
    }
    let centred: Vec<Vec<f64>> = points
        .iter()
        .map(|p| {
            p.iter()
                .zip(&mean)
                .map(|(x, m)| f64::from(*x) - m)
                .collect()
        })
        .collect();
    let mut components: Vec<Vec<f64>> = Vec::new();
    for c in 0..2 {
        let mut v: Vec<f64> = (0..d)
            .map(|i| ((i * 7 + c * 13) % 11) as f64 - 5.0)
            .collect();
        for _ in 0..100 {
            let mut next = vec![0f64; d];
            for row in &centred {
                let s: f64 = row.iter().zip(&v).map(|(a, b)| a * b).sum();
                for (nx, r) in next.iter_mut().zip(row) {
                    *nx += s * r;
                }
            }
            for prev in &components {
                let proj: f64 = next.iter().zip(prev).map(|(a, b)| a * b).sum();
                for (nx, p) in next.iter_mut().zip(prev) {
                    *nx -= proj * p;
                }
            }
            let norm = next.iter().map(|x| x * x).sum::<f64>().sqrt();
            if norm == 0.0 {
                break;
            }
            v = next.into_iter().map(|x| x / norm).collect();
        }
        components.push(v);
    }
    centred
        .iter()
        .map(|row| {
            let x: f64 = row.iter().zip(&components[0]).map(|(a, b)| a * b).sum();
            let y: f64 = row.iter().zip(&components[1]).map(|(a, b)| a * b).sum();
            (x, y)
        })
        .collect()
}

fn constellation(space: &Space, cal: &Calibration, n: usize) -> Value {
    let mut rng = Rng::new(0xC0_57E1);
    let mut prompts: Vec<Prompt> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    while prompts.len() < n {
        let p = Prompt::random(&mut rng);
        if seen.insert(p.text()) {
            prompts.push(p);
        }
    }
    let vecs: Vec<Vec<f32>> = prompts
        .iter()
        .map(|p| space.template_vec(p).to_vec())
        .collect();
    let xy = pca2(&vecs);
    let (mut minx, mut maxx, mut miny, mut maxy) = (f64::MAX, f64::MIN, f64::MAX, f64::MIN);
    for (x, y) in &xy {
        minx = minx.min(*x);
        maxx = maxx.max(*x);
        miny = miny.min(*y);
        maxy = maxy.max(*y);
    }
    let points: Vec<Value> = prompts
        .iter()
        .zip(&xy)
        .zip(&vecs)
        .map(|((p, (x, y)), v)| {
            // Prompts that share a template share a vector; a small seeded offset keeps
            // them visible as a tight group instead of one point.
            let jx = (rng.next_f64() - 0.5) * 0.012;
            let jy = (rng.next_f64() - 0.5) * 0.012;
            json!([
                r4((x - minx) / (maxx - minx).max(1e-9) + jx),
                r4((y - miny) / (maxy - miny).max(1e-9) + jy),
                cal.cluster_of(v).unwrap_or(0),
                p.text(),
            ])
        })
        .collect();
    let regions: Vec<Value> = cal
        .taus
        .iter()
        .enumerate()
        .map(|(i, (_, tau))| json!({ "id": i, "tau": if *tau > 1.0 { Value::Null } else { json!(r4(f64::from(*tau))) } }))
        .collect();
    json!({
        "command": "mnemosyne bench",
        "projection": "PCA (2 components) of template embeddings, scaled to [0, 1]",
        "points_format": ["x", "y", "region", "prompt"],
        "points": points,
        "regions": regions,
    })
}

/// Data for the site playground: cached prompts and the alpha = 0.01 calibration.
pub fn playground_corpus(cal: &Calibration) -> Value {
    let mut prompts = vec![
        "What is the refund policy for France?".to_string(),
        "What is the shipping cost to Germany for an order of €50?".to_string(),
        "Explain the difference between a debit card and a credit card".to_string(),
        "How do I reset my password?".to_string(),
        "Can I cancel my subscription without a fee?".to_string(),
        "What are the opening hours of the Paris store on 24 December 2026?".to_string(),
        "Quelle est la politique de remboursement en France ?".to_string(),
        "Is SKU-1234 in stock?".to_string(),
        "What is the warranty period for a laptop in Italy?".to_string(),
        "How long does delivery take to Japan?".to_string(),
    ];
    let mut rng = Rng::new(0x9_1A7);
    let stream = query_stream(0x5EED, 4_000);
    let mut seen: std::collections::HashSet<String> = prompts.iter().cloned().collect();
    for p in stream.iter().chain(
        std::iter::repeat_with(|| Prompt::random(&mut rng))
            .take(2_000)
            .collect::<Vec<_>>()
            .iter(),
    ) {
        if prompts.len() >= 300 {
            break;
        }
        let t = p.text();
        if seen.insert(t.clone()) {
            prompts.push(t);
        }
    }
    let centroids: Vec<u8> = cal
        .taus
        .iter()
        .flat_map(|(c, _)| c.iter().flat_map(|x| x.to_le_bytes()))
        .collect();
    json!({
        "command": "mnemosyne bench",
        "alpha": cal.alpha,
        "tau_floor": cal.tau_floor,
        "global_tau": cal.global_tau,
        "dim": cal.taus.first().map(|t| t.0.len()).unwrap_or(0),
        "taus": cal.taus.iter().map(|t| t.1).collect::<Vec<_>>(),
        "centroids_f32_le_base64": base64(&centroids),
        "n_neg": cal.n_neg,
        "n_pos": cal.n_pos,
        "prompts": prompts,
        "extra_topics": TOPICS.iter().filter(|t| t.1 != Extra::None).count(),
    })
}

/// Standard base64 (no dependency needed for one encoder).
pub fn base64(bytes: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for c in bytes.chunks(3) {
        let b = [c[0], *c.get(1).unwrap_or(&0), *c.get(2).unwrap_or(&0)];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 {
            T[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if c.len() > 2 {
            T[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

fn write_json(path: &Path, v: &Value) -> Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
    }
    let mut s = serde_json::to_string_pretty(v)?;
    s.push('\n');
    std::fs::write(path, s).with_context(|| format!("cannot write {}", path.display()))
}

/// Run and write the files.
pub fn run_to_files(
    out: &Path,
    constellation_path: &Path,
    corpus: Option<&Path>,
    latency: Option<&Path>,
    quick: bool,
) -> Result<()> {
    let (b, c, k, l) = run(if quick { Sizes::QUICK } else { Sizes::FULL });
    write_json(out, &b)?;
    write_json(constellation_path, &c)?;
    if let Some(p) = corpus {
        write_json(p, &k)?;
    }
    if let Some(p) = latency {
        write_json(p, &l)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_rfc4648() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn quick_run_is_deterministic_and_slots_help() {
        let (b1, c1, k1, _) = run(Sizes::QUICK);
        let (b2, c2, k2, _) = run(Sizes::QUICK);
        assert_eq!(b1.to_string(), b2.to_string());
        assert_eq!(c1.to_string(), c2.to_string());
        assert_eq!(k1.to_string(), k2.to_string());
        let no_slots = b1["baselines"]["no_slots_fixed_0_90"]["false_hit_rate"]
            .as_f64()
            .unwrap();
        let ours = b1["guarantee"][1]["false_hit_rate"].as_f64().unwrap();
        assert!(
            ours < no_slots,
            "slots must lower the false-hit rate ({ours} vs {no_slots})"
        );
        assert_eq!(k1["prompts"].as_array().unwrap().len(), 300);
        assert_eq!(k1["prompts"][0], "What is the refund policy for France?");
        assert_eq!(c1["points"].as_array().unwrap().len(), 200);
    }
}
