//! Shadow verification, labelled pairs and recalibration.
//!
//! One seeded sampler decides, with probability `shadow_rate`, whether a lookup becomes a
//! labelled pair:
//!
//! - **Hit:** the same (masked) request is sent upstream in the background and the fresh
//!   answer is compared with the cached one. A disagreement is a confirmed false hit: it is
//!   counted, the entry is removed, and (with `moonshot`) an antibody is formed.
//! - **Near miss** (best equal-slot candidate at or above `tau_floor`): the upstream answer
//!   arrives anyway, so it is compared with the candidate's cached answer for free.
//!
//! Sampling both sides of the threshold keeps the labels a uniform sample of all lookups
//! above the floor, which is what the conformal guarantee needs (labelling only hits would
//! censor the negatives below the current threshold). Every `recalibrate_every` labels the
//! thresholds are recomputed.

use std::sync::atomic::Ordering;
use std::sync::Arc;

use anyhow::{bail, Result};
use mnemosyne_core::conformal::{recalibrate as conformal_recalibrate, Calibration, EmbeddedPair};
use mnemosyne_core::embed::{dot, Embedder};
use mnemosyne_core::slots::{extract, SlotKind};
use serde_json::Value;

use crate::metrics::inc;
use crate::request::Prepared;
use crate::server::{answer_text, lock, now_secs, read, write, AppState, Keyed};

/// Answer-embedding similarity at which two answers agree.
pub const AGREE_SIM: f32 = 0.90;

/// Two answers agree when their embeddings are close and their numbers, amounts and dates
/// are the same.
pub fn answers_agree(st: &AppState, a: &str, b: &str) -> bool {
    let facts = |s: &str| {
        let (_, slots) = extract(s);
        let mut v: Vec<(SlotKind, String)> = slots
            .key()
            .into_iter()
            .filter(|(k, _)| matches!(k, SlotKind::Number | SlotKind::Money | SlotKind::Date))
            .collect();
        v.sort();
        v
    };
    if facts(a) != facts(b) {
        return false;
    }
    let e = read!(st.hash);
    let (va, vb) = (e.embed(&a.to_lowercase()), e.embed(&b.to_lowercase()));
    dot(&va, &vb) >= AGREE_SIM
}

/// Draw from the shadow sampler.
pub fn sample(st: &AppState) -> bool {
    let rate = st.config.cache.shadow_rate;
    rate > 0.0 && lock!(st.shadow_rng).chance(rate)
}

fn record(st: &Arc<AppState>, pair: EmbeddedPair) {
    if let Err(e) = lock!(st.store).add_pair(&pair, now_secs()) {
        tracing::warn!(error = %e, "cannot record label");
        return;
    }
    inc(&st.metrics.labels);
    let since = st.labels_since.fetch_add(1, Ordering::SeqCst) + 1;
    if since >= st.config.cache.recalibrate_every as u64 {
        st.labels_since.store(0, Ordering::SeqCst);
        match recalibrate(st) {
            Ok(cal) => tracing::info!(
                version = cal.version,
                regions = cal.taus.len(),
                "recalibrated"
            ),
            Err(e) => tracing::info!(reason = %e, "recalibration skipped"),
        }
    }
}

/// Maybe launch a background verification of a hit.
pub fn maybe_verify_hit(
    st: &Arc<AppState>,
    prepared: &Prepared,
    keyed: &Keyed,
    id: u64,
    sim: f32,
    cached: &Value,
) {
    if !sample(st) {
        return;
    }
    let mut body = prepared.body.clone();
    if let Some(o) = body.as_object_mut() {
        o.insert("stream".into(), Value::Bool(false));
        o.remove("stream_options");
    }
    let cached_answer = answer_text(cached);
    let vector = keyed.vector.clone();
    let query_template = keyed.template.text.clone();
    let tenant = keyed.tenant.clone();
    let st = st.clone();
    tokio::spawn(async move {
        let Ok(bytes) = serde_json::to_vec(&body) else {
            return;
        };
        let Ok(resp) = st.upstream.send(bytes).await else {
            inc(&st.metrics.upstream_errors);
            return;
        };
        if !resp.status().is_success() {
            return;
        }
        let Ok(v) = resp.json::<Value>().await else {
            return;
        };
        let fresh = answer_text(&v);
        let agree = answers_agree(&st, &fresh, &cached_answer);
        inc(&st.metrics.verified_hits);
        if !agree {
            inc(&st.metrics.false_hits);
            confirmed_false_hit(&st, &tenant, id, &query_template);
        }
        record(
            &st,
            EmbeddedPair {
                sim,
                same_answer: agree,
                embedding: vector,
            },
        );
    });
}

/// A confirmed false hit: drop the wrong entry and, with `moonshot`, learn from it.
pub fn confirmed_false_hit(st: &Arc<AppState>, tenant: &str, id: u64, query_template: &str) {
    let removed = write!(st.engine).remove(id);
    if let Some(meta) = removed {
        let _ = lock!(st.store).delete_entry(&meta.tenant, id);
        if st.config.moonshot {
            crate::immune_hook::learn(st, tenant, query_template, &meta.template);
        }
    }
}

/// Label a miss whose best equal-slot neighbour is above the floor (no extra upstream call).
pub fn label_miss(st: &Arc<AppState>, keyed: &Keyed, fresh_answer: &str) {
    let Some((id, sim)) = keyed.lookup.best_equal else {
        return;
    };
    if sim < st.config.cache.tau_floor || !sample(st) {
        return;
    }
    let Some(owner) = read!(st.engine).entry(id).map(|e| e.tenant.clone()) else {
        return;
    };
    let Ok(Some(payload)) = lock!(st.store).payload(&owner, id) else {
        return;
    };
    let Ok(cached) = serde_json::from_slice::<Value>(&payload) else {
        return;
    };
    let agree = answers_agree(st, fresh_answer, &answer_text(&cached));
    record(
        st,
        EmbeddedPair {
            sim,
            same_answer: agree,
            embedding: keyed.vector.clone(),
        },
    );
}

/// Minimum negatives for a finite threshold at level `alpha`.
pub fn min_negatives(alpha: f64) -> usize {
    ((1.0 / alpha).ceil() as usize).saturating_sub(1).max(1)
}

/// Recalibrate from every stored label; keeps the current calibration when there are too
/// few negatives to certify any threshold.
pub fn recalibrate(st: &Arc<AppState>) -> Result<Calibration> {
    let pairs = lock!(st.store).pairs()?;
    let negatives = pairs.iter().filter(|p| !p.same_answer).count();
    let need = min_negatives(st.config.cache.alpha);
    if negatives < need {
        bail!(
            "{negatives} negative labels, at least {need} are needed at alpha = {}",
            st.config.cache.alpha
        );
    }
    let version = read!(st.engine).calibration.version + 1;
    let cal = conformal_recalibrate(
        &pairs,
        st.config.cache.alpha,
        st.config.cache.tau_floor,
        version,
    );
    lock!(st.store).save_calibration(&cal)?;
    write!(st.engine).calibration = cal.clone();
    inc(&st.metrics.recalibrations);
    Ok(cal)
}
