//! Latency padding for cross-tenant hits.
//!
//! A hit on a shared entry is delayed until a duration sampled from the tenant's own recent
//! miss latencies (the last 512, per model and per streaming mode) has passed since the
//! request arrived. A prober then sees shared hits with the same latency distribution as
//! its own misses, so timing cannot tell "someone else asked this" from "nobody did".
//! Same-tenant hits are never padded.

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use mnemosyne_core::rng::Rng;

/// Samples kept per reservoir.
pub const RESERVOIR: usize = 512;
/// Delay used before any miss has been observed for the model (milliseconds).
pub const DEFAULT_PAD_MS: f64 = 500.0;

type Key = (String, String, bool);

/// Miss-latency reservoirs.
#[derive(Debug, Default)]
pub struct Padding {
    tenant: Mutex<HashMap<Key, VecDeque<f64>>>,
    model: Mutex<HashMap<(String, bool), VecDeque<f64>>>,
}

fn push(q: &mut VecDeque<f64>, v: f64) {
    if q.len() == RESERVOIR {
        q.pop_front();
    }
    q.push_back(v);
}

impl Padding {
    /// Record a miss latency.
    pub fn record(&self, tenant: &str, model: &str, stream: bool, ms: f64) {
        if let Ok(mut m) = self.tenant.lock() {
            push(
                m.entry((tenant.to_string(), model.to_string(), stream))
                    .or_default(),
                ms,
            );
        }
        if let Ok(mut m) = self.model.lock() {
            push(m.entry((model.to_string(), stream)).or_default(), ms);
        }
    }

    /// Number of samples in a tenant's reservoir.
    pub fn len(&self, tenant: &str, model: &str, stream: bool) -> usize {
        self.tenant
            .lock()
            .ok()
            .and_then(|m| {
                m.get(&(tenant.to_string(), model.to_string(), stream))
                    .map(VecDeque::len)
            })
            .unwrap_or(0)
    }

    /// True when no sample was ever recorded.
    pub fn is_empty(&self) -> bool {
        self.model.lock().map(|m| m.is_empty()).unwrap_or(true)
    }

    /// Sample a target latency: the tenant's reservoir, else the model's, else the default.
    pub fn sample(&self, tenant: &str, model: &str, stream: bool, rng: &mut Rng) -> f64 {
        let pick = |q: &VecDeque<f64>, rng: &mut Rng| q.get(rng.below(q.len())).copied();
        if let Ok(m) = self.tenant.lock() {
            if let Some(v) = m
                .get(&(tenant.to_string(), model.to_string(), stream))
                .and_then(|q| pick(q, rng))
            {
                return v;
            }
        }
        if let Ok(m) = self.model.lock() {
            if let Some(v) = m
                .get(&(model.to_string(), stream))
                .and_then(|q| pick(q, rng))
            {
                return v;
            }
        }
        DEFAULT_PAD_MS
    }
}

/// Sleep until `started + ms`; returns the padding actually added (milliseconds).
///
/// Timer sleeps round up to the next tick, which would make every padded hit about a
/// millisecond slower than the miss it imitates. So the task sleeps until shortly before
/// the deadline and then yields until the exact instant.
pub async fn pad_until(started: Instant, ms: f64) -> f64 {
    let deadline = started + Duration::from_secs_f64(ms.max(0.0) / 1000.0);
    let now = Instant::now();
    if deadline <= now {
        return 0.0;
    }
    let added = (deadline - now).as_secs_f64() * 1000.0;
    let early = Duration::from_micros(1_500);
    if deadline - now > early {
        tokio::time::sleep_until(tokio::time::Instant::from_std(deadline - early)).await;
    }
    while Instant::now() < deadline {
        tokio::task::yield_now().await;
    }
    added
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reservoir_is_bounded_and_falls_back() {
        let p = Padding::default();
        let mut rng = Rng::new(1);
        assert_eq!(p.sample("a", "m", false, &mut rng), DEFAULT_PAD_MS);
        for i in 0..600 {
            p.record("a", "m", false, f64::from(i));
        }
        assert_eq!(p.len("a", "m", false), RESERVOIR);
        let s = p.sample("a", "m", false, &mut rng);
        assert!((88.0..600.0).contains(&s), "only the last 512 samples: {s}");
        let other = p.sample("b", "m", false, &mut rng);
        assert!(
            (88.0..600.0).contains(&other),
            "falls back to the model reservoir"
        );
        assert_eq!(
            p.sample("a", "m", true, &mut rng),
            DEFAULT_PAD_MS,
            "streaming is separate"
        );
    }

    #[tokio::test]
    async fn pads_to_the_deadline() {
        let t = Instant::now();
        let added = pad_until(t, 30.0).await;
        assert!(t.elapsed().as_millis() >= 30);
        assert!(added > 0.0);
        assert_eq!(
            pad_until(Instant::now() - Duration::from_secs(1), 10.0).await,
            0.0
        );
    }
}
