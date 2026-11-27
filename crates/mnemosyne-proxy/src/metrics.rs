//! Counters, latency reservoirs, the Prometheus text format and the `/stats` document.

use std::collections::VecDeque;
use std::fmt::Write as _;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use mnemosyne_core::conformal::wilson;
use serde_json::{json, Value};

/// A bounded window of the most recent samples.
#[derive(Debug, Default)]
pub struct Window {
    samples: Mutex<VecDeque<f64>>,
}

const WINDOW: usize = 2048;

impl Window {
    /// Record a sample.
    pub fn push(&self, v: f64) {
        if let Ok(mut s) = self.samples.lock() {
            if s.len() == WINDOW {
                s.pop_front();
            }
            s.push_back(v);
        }
    }

    /// Quantile in `[0, 1]` (0 when empty).
    pub fn quantile(&self, q: f64) -> f64 {
        let Ok(s) = self.samples.lock() else {
            return 0.0;
        };
        if s.is_empty() {
            return 0.0;
        }
        let mut v: Vec<f64> = s.iter().copied().collect();
        v.sort_by(f64::total_cmp);
        let i = ((v.len() - 1) as f64 * q.clamp(0.0, 1.0)).round() as usize;
        v[i]
    }
}

/// All counters.
#[derive(Debug, Default)]
pub struct Metrics {
    /// Cache hits.
    pub hits: AtomicU64,
    /// Cache misses.
    pub misses: AtomicU64,
    /// Requests that bypassed the cache.
    pub bypasses: AtomicU64,
    /// Requests rejected (auth, budget, PII block, injection block, bad request).
    pub rejected: AtomicU64,
    /// Upstream failures.
    pub upstream_errors: AtomicU64,
    /// Answers stored.
    pub stored: AtomicU64,
    /// Personal-data findings masked.
    pub pii_masked: AtomicU64,
    /// Prompts flagged as injection.
    pub injection_flagged: AtomicU64,
    /// HTTP embedder fallbacks to the hash embedder.
    pub embed_fallbacks: AtomicU64,
    /// Micro-euros saved by hits.
    pub saved_micro_eur: AtomicU64,
    /// Micro-euros spent upstream.
    pub spent_micro_eur: AtomicU64,
    /// Hits verified by shadow calls.
    pub verified_hits: AtomicU64,
    /// Verified hits whose answers disagreed (confirmed false hits).
    pub false_hits: AtomicU64,
    /// Labelled pairs recorded.
    pub labels: AtomicU64,
    /// Recalibrations run.
    pub recalibrations: AtomicU64,
    /// Hits on shared entries from another tenant.
    pub cross_tenant_hits: AtomicU64,
    /// Entries promoted to shared.
    pub promotions: AtomicU64,
    /// Antibodies formed.
    pub antibodies: AtomicU64,
    /// Hits blocked by an antibody.
    pub antibody_blocks: AtomicU64,
    /// Added latency of hits (ms).
    pub hit_latency: Window,
    /// Added latency of misses beyond the upstream call (ms).
    pub miss_overhead: Window,
    /// Padding applied to cross-tenant hits (ms).
    pub padding: Window,
}

fn get(c: &AtomicU64) -> u64 {
    c.load(Ordering::Relaxed)
}

/// Increment a counter.
pub fn inc(c: &AtomicU64) {
    c.fetch_add(1, Ordering::Relaxed);
}

/// Add to a counter.
pub fn add(c: &AtomicU64, v: u64) {
    c.fetch_add(v, Ordering::Relaxed);
}

impl Metrics {
    /// Shadow-verified false-hit estimate with its Wilson 95% interval.
    pub fn false_hit_estimate(&self) -> (f64, f64, f64, u64) {
        let n = get(&self.verified_hits);
        let (p, lo, hi) = wilson(get(&self.false_hits), n, 1.96);
        (p, lo, hi, n)
    }

    /// The `/stats` document.
    pub fn stats(
        &self,
        entries: usize,
        shared_entries: usize,
        tau: f32,
        calibration_version: u32,
    ) -> Value {
        let (p, lo, hi, n) = self.false_hit_estimate();
        let lookups = get(&self.hits) + get(&self.misses);
        json!({
            "hits": get(&self.hits),
            "misses": get(&self.misses),
            "bypasses": get(&self.bypasses),
            "rejected": get(&self.rejected),
            "hit_rate": if lookups == 0 { 0.0 } else { get(&self.hits) as f64 / lookups as f64 },
            "entries": entries,
            "shared_entries": shared_entries,
            "false_hit_estimate": {
                "rate": p, "ci95_low": lo, "ci95_high": hi, "verified_hits": n,
                "false_hits": get(&self.false_hits), "method": "wilson",
            },
            "savings": {
                "saved_eur": get(&self.saved_micro_eur) as f64 / 1e6,
                "spent_eur": get(&self.spent_micro_eur) as f64 / 1e6,
            },
            "latency_ms": {
                "hit_p50": self.hit_latency.quantile(0.5), "hit_p99": self.hit_latency.quantile(0.99),
                "miss_overhead_p50": self.miss_overhead.quantile(0.5),
                "miss_overhead_p99": self.miss_overhead.quantile(0.99),
            },
            "calibration": { "global_tau": tau, "version": calibration_version, "labels": get(&self.labels) },
            "sharing": { "cross_tenant_hits": get(&self.cross_tenant_hits), "padding_ms_p50": self.padding.quantile(0.5) },
            "immune": { "antibodies": get(&self.antibodies), "blocks": get(&self.antibody_blocks) },
        })
    }

    /// Prometheus text exposition.
    pub fn prometheus(&self, entries: usize, shared_entries: usize) -> String {
        let mut s = String::new();
        let mut counter = |name: &str, help: &str, v: u64| {
            let _ = writeln!(s, "# HELP mnemosyne_{name} {help}\n# TYPE mnemosyne_{name} counter\nmnemosyne_{name} {v}");
        };
        counter("hits_total", "Cache hits.", get(&self.hits));
        counter("misses_total", "Cache misses.", get(&self.misses));
        counter(
            "bypasses_total",
            "Requests that bypassed the cache.",
            get(&self.bypasses),
        );
        counter("rejected_total", "Rejected requests.", get(&self.rejected));
        counter(
            "upstream_errors_total",
            "Upstream failures.",
            get(&self.upstream_errors),
        );
        counter("stored_total", "Answers stored.", get(&self.stored));
        counter(
            "pii_masked_total",
            "Personal-data findings masked.",
            get(&self.pii_masked),
        );
        counter(
            "injection_flagged_total",
            "Prompts flagged as injection.",
            get(&self.injection_flagged),
        );
        counter(
            "embed_fallbacks_total",
            "HTTP embedder fallbacks.",
            get(&self.embed_fallbacks),
        );
        counter(
            "saved_micro_eur_total",
            "Micro-euros saved by hits.",
            get(&self.saved_micro_eur),
        );
        counter(
            "spent_micro_eur_total",
            "Micro-euros spent upstream.",
            get(&self.spent_micro_eur),
        );
        counter(
            "verified_hits_total",
            "Hits verified by shadow calls.",
            get(&self.verified_hits),
        );
        counter(
            "false_hits_total",
            "Confirmed false hits.",
            get(&self.false_hits),
        );
        counter(
            "labels_total",
            "Labelled pairs recorded.",
            get(&self.labels),
        );
        counter(
            "recalibrations_total",
            "Recalibrations.",
            get(&self.recalibrations),
        );
        counter(
            "cross_tenant_hits",
            "Hits on shared entries.",
            get(&self.cross_tenant_hits),
        );
        counter(
            "promotions_total",
            "Entries promoted to shared.",
            get(&self.promotions),
        );
        counter(
            "antibodies_total",
            "Antibodies formed.",
            get(&self.antibodies),
        );
        counter(
            "antibody_blocks_total",
            "Hits blocked by an antibody.",
            get(&self.antibody_blocks),
        );
        let (p, lo, hi, _) = self.false_hit_estimate();
        let _ = writeln!(s, "# HELP mnemosyne_entries Live entries.\n# TYPE mnemosyne_entries gauge\nmnemosyne_entries {entries}");
        let _ = writeln!(s, "# HELP mnemosyne_shared_entries Shared entries.\n# TYPE mnemosyne_shared_entries gauge\nmnemosyne_shared_entries {shared_entries}");
        let _ = writeln!(s, "# HELP mnemosyne_false_hit_rate Shadow-verified false-hit rate.\n# TYPE mnemosyne_false_hit_rate gauge\nmnemosyne_false_hit_rate {p}\nmnemosyne_false_hit_rate_ci95_low {lo}\nmnemosyne_false_hit_rate_ci95_high {hi}");
        let _ = writeln!(s, "# HELP mnemosyne_hit_latency_ms Added latency of hits.\n# TYPE mnemosyne_hit_latency_ms gauge\nmnemosyne_hit_latency_ms{{quantile=\"0.5\"}} {}\nmnemosyne_hit_latency_ms{{quantile=\"0.99\"}} {}", self.hit_latency.quantile(0.5), self.hit_latency.quantile(0.99));
        let _ = writeln!(s, "# HELP mnemosyne_padding_ms_p50 Median padding of cross-tenant hits.\n# TYPE mnemosyne_padding_ms_p50 gauge\nmnemosyne_padding_ms_p50 {}", self.padding.quantile(0.5));
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_quantiles() {
        let w = Window::default();
        assert_eq!(w.quantile(0.5), 0.0);
        for i in 1..=100 {
            w.push(f64::from(i));
        }
        assert_eq!(w.quantile(0.0), 1.0);
        assert_eq!(w.quantile(1.0), 100.0);
        assert!((w.quantile(0.5) - 50.0).abs() <= 1.0);
    }

    #[test]
    fn stats_and_prometheus() {
        let m = Metrics::default();
        inc(&m.hits);
        add(&m.verified_hits, 100);
        add(&m.false_hits, 2);
        let s = m.stats(5, 1, 0.95, 3);
        assert_eq!(s["hits"], 1);
        assert!(s["false_hit_estimate"]["ci95_high"].as_f64().unwrap() > 0.02);
        let p = m.prometheus(5, 1);
        assert!(p.contains("mnemosyne_hits_total 1"));
        assert!(p.contains("mnemosyne_shared_entries 1"));
    }
}
