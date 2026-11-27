//! Labelled pairs and recalibration.

use std::sync::Arc;

use anyhow::{bail, Result};
use mnemosyne_core::conformal::{recalibrate as conformal_recalibrate, Calibration};

use crate::metrics::inc;
use crate::server::{lock, write, AppState, Keyed};

/// Record a label from a miss whose best equal-slot neighbour is known (added in P4).
pub fn label_miss(_st: &Arc<AppState>, _keyed: &Keyed, _answer: &str) {}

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
    let version = crate::server::read!(st.engine).calibration.version + 1;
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
