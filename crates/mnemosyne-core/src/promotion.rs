//! Crowd-proven sharing: k-tenant promotion.
//!
//! Every entry starts private to its tenant. It becomes shared only when at least `k`
//! distinct tenants have independently missed on the same key
//! `(template hash, canonical slots, model, system prompt hash)`. Keys and tenants are
//! counted as HMACs under a server secret, so the store never needs plaintext prompts or
//! tenant names to count. Prompts with any personal-data finding are never eligible.

use std::collections::{BTreeSet, HashMap};

use hmac::{Hmac, KeyInit, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;

use crate::slots::SlotKey;
use crate::template::sha256_hex;

/// Visibility of an entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Visibility {
    /// Only its tenant can hit it.
    Private,
    /// Any tenant can hit it.
    Shared,
}

/// The material a promotion key is computed from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromotionKey<'a> {
    /// Exact template text.
    pub template: &'a str,
    /// Canonical slots.
    pub slots: &'a SlotKey,
    /// Model.
    pub model: &'a str,
    /// SHA-256 of the system prompt.
    pub system_prompt_sha256: &'a str,
}

/// Where the `(key, tenant)` observations live.
pub trait PromotionBackend {
    /// Record an observation (idempotent).
    fn insert(&mut self, key: [u8; 32], tenant: [u8; 32]);
    /// Number of distinct tenants seen for a key.
    fn distinct(&self, key: &[u8; 32]) -> usize;
}

/// In-memory backend (tests, simulations, the playground).
#[derive(Debug, Default, Clone)]
pub struct MemoryBackend {
    seen: HashMap<[u8; 32], BTreeSet<[u8; 32]>>,
}

impl PromotionBackend for MemoryBackend {
    fn insert(&mut self, key: [u8; 32], tenant: [u8; 32]) {
        self.seen.entry(key).or_default().insert(tenant);
    }

    fn distinct(&self, key: &[u8; 32]) -> usize {
        self.seen.get(key).map_or(0, BTreeSet::len)
    }
}

/// The promotion rule.
#[derive(Clone)]
pub struct PromotionTable {
    hmac_key: [u8; 32],
    /// Distinct tenants needed.
    pub k: usize,
}

impl std::fmt::Debug for PromotionTable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PromotionTable")
            .field("k", &self.k)
            .finish_non_exhaustive()
    }
}

impl PromotionTable {
    /// New table with a server secret.
    pub fn new(hmac_key: [u8; 32], k: usize) -> Self {
        PromotionTable {
            hmac_key,
            k: k.max(2),
        }
    }

    fn mac(&self, domain: &str, data: &[u8]) -> [u8; 32] {
        // HMAC accepts keys of any length, so this cannot fail.
        let Ok(mut m) = <Hmac<Sha256> as KeyInit>::new_from_slice(&self.hmac_key) else {
            return [0u8; 32];
        };
        m.update(domain.as_bytes());
        m.update(&[0]);
        m.update(data);
        m.finalize().into_bytes().into()
    }

    /// Keyed hash of a promotion key.
    pub fn key_hmac(&self, key: &PromotionKey<'_>) -> [u8; 32] {
        let slots: Vec<String> = key
            .slots
            .iter()
            .map(|(k, v)| format!("{}={v}", k.name()))
            .collect();
        let material = format!(
            "{}\u{0}{}\u{0}{}\u{0}{}",
            sha256_hex(key.template),
            slots.join("\u{1}"),
            key.model,
            key.system_prompt_sha256
        );
        self.mac("key", material.as_bytes())
    }

    /// Keyed hash of a tenant name.
    pub fn tenant_hmac(&self, tenant: &str) -> [u8; 32] {
        self.mac("tenant", tenant.as_bytes())
    }

    /// Keyed hash of a token (used by the immune system to share antibodies).
    pub fn token_hmac(&self, token: &str) -> [u8; 32] {
        self.mac("token", token.as_bytes())
    }

    /// Record that `tenant` missed on `key`; returns the key's visibility afterwards.
    pub fn observe(
        &self,
        backend: &mut dyn PromotionBackend,
        tenant: &str,
        key: &PromotionKey<'_>,
        has_personal_data: bool,
    ) -> (Visibility, usize) {
        if has_personal_data {
            return (Visibility::Private, 0);
        }
        let k = self.key_hmac(key);
        backend.insert(k, self.tenant_hmac(tenant));
        let n = backend.distinct(&k);
        (
            if n >= self.k {
                Visibility::Shared
            } else {
                Visibility::Private
            },
            n,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::slots::SlotKind;

    fn key(slots: &SlotKey) -> PromotionKey<'_> {
        PromotionKey {
            template: "refund policy for {COUNTRY}",
            slots,
            model: "m",
            system_prompt_sha256: "s",
        }
    }

    #[test]
    fn private_until_the_third_distinct_tenant() {
        let t = PromotionTable::new([1; 32], 3);
        let mut b = MemoryBackend::default();
        let slots = vec![(SlotKind::Country, "FR".to_string())];
        assert_eq!(
            t.observe(&mut b, "a", &key(&slots), false),
            (Visibility::Private, 1)
        );
        assert_eq!(
            t.observe(&mut b, "a", &key(&slots), false),
            (Visibility::Private, 1),
            "same tenant counts once"
        );
        assert_eq!(
            t.observe(&mut b, "b", &key(&slots), false),
            (Visibility::Private, 2)
        );
        assert_eq!(
            t.observe(&mut b, "b", &key(&slots), false),
            (Visibility::Private, 2)
        );
        assert_eq!(
            t.observe(&mut b, "c", &key(&slots), false),
            (Visibility::Shared, 3)
        );
        let es = vec![(SlotKind::Country, "ES".to_string())];
        assert_eq!(
            t.observe(&mut b, "d", &key(&es), false).0,
            Visibility::Private,
            "other slots, other key"
        );
    }

    #[test]
    fn personal_data_is_never_promoted() {
        let t = PromotionTable::new([1; 32], 2);
        let mut b = MemoryBackend::default();
        let slots = Vec::new();
        for tenant in ["a", "b", "c", "d"] {
            assert_eq!(
                t.observe(&mut b, tenant, &key(&slots), true).0,
                Visibility::Private
            );
        }
    }

    #[test]
    fn hmacs_are_keyed_and_domain_separated() {
        let a = PromotionTable::new([1; 32], 3);
        let b = PromotionTable::new([2; 32], 3);
        assert_ne!(a.tenant_hmac("x"), b.tenant_hmac("x"));
        assert_ne!(a.tenant_hmac("x"), a.token_hmac("x"));
        assert_eq!(PromotionTable::new([1; 32], 1).k, 2);
    }
}
