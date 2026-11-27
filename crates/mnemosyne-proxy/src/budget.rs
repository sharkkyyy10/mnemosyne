//! Per-tenant monthly budgets. Cost = prompt tokens × input price + completion tokens ×
//! output price, with prices in euros per million tokens (that is, micro-euros per token).

use serde_json::Value;

use crate::config::Price;

/// Cost of one upstream call in micro-euros, from its `usage` object.
pub fn cost_micro_eur(usage: Option<&Value>, price: Price) -> u64 {
    let tokens = |k: &str| {
        usage
            .and_then(|u| u.get(k))
            .and_then(Value::as_u64)
            .unwrap_or(0) as f64
    };
    let cost = tokens("prompt_tokens") * price.input_eur_per_mtok
        + tokens("completion_tokens") * price.output_eur_per_mtok;
    cost.max(0.0).round() as u64
}

/// Rough token estimate (4 characters per token) when a streamed answer has no usage.
pub fn estimate_tokens(text: &str) -> u64 {
    (text.chars().count() as u64).div_ceil(4)
}

/// `YYYY-MM` of a unix timestamp (UTC), without a date library.
pub fn month_key(unix_secs: u64) -> String {
    // Howard Hinnant's civil-from-days algorithm.
    let z = (unix_secs / 86_400) as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}")
}

/// Budget in micro-euros.
pub fn budget_micro_eur(eur: f64) -> u64 {
    (eur.max(0.0) * 1_000_000.0).round() as u64
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn cost() {
        let p = Price {
            input_eur_per_mtok: 2.0,
            output_eur_per_mtok: 8.0,
        };
        let u = json!({"prompt_tokens": 100, "completion_tokens": 50});
        assert_eq!(cost_micro_eur(Some(&u), p), 600);
        assert_eq!(cost_micro_eur(None, p), 0);
        assert_eq!(budget_micro_eur(1.5), 1_500_000);
        assert_eq!(estimate_tokens("abcdefgh"), 2);
    }

    #[test]
    fn months() {
        assert_eq!(month_key(0), "1970-01");
        assert_eq!(month_key(1_798_761_600), "2027-01");
        assert_eq!(month_key(1_798_761_599), "2026-12");
        assert_eq!(month_key(951_782_400), "2000-02");
    }
}
