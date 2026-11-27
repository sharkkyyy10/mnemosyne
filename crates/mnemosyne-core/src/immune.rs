//! The cache immune system: learned slot classes from confirmed false hits.
//!
//! Every confirmed false hit (from shadow verification or an admin report) becomes an
//! **antibody**. The two templates are diffed token by token; when each side differs by one
//! or two substituted tokens (`{pro}` vs `{max}`), those tokens become a learned slot class.
//! Only substitutions count (both sides the same size): a diff like `{what, is, pro}` vs
//! `{what's, max}` would teach the wording as a class and block honest paraphrases. Classes
//! that share a token merge (union-find), so `{pro, max}` and `{max, ultra}` become
//! `LEARNED_n = {pro, max, ultra}`. Two prompts that differ inside a class can never hit
//! each other again.
//!
//! Only keyed hashes of tokens are kept, never the tokens. An antibody is visible to the
//! tenants that confirmed it, and to everyone once `k` distinct tenants confirmed it with at
//! least two confirmations. A class that has not blocked anything for 90 days is retired.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde::{Deserialize, Serialize};

use crate::embed::tokens;
use crate::promotion::PromotionTable;

/// Seconds of inactivity after which a class is retired.
pub const DECAY_SECS: u64 = 90 * 24 * 3600;
/// Largest token substitution (per side) that forms an antibody.
pub const MAX_DIFF: usize = 2;

/// A learned slot class.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Class {
    /// Stable class id (`LEARNED_<id>`).
    pub id: u32,
    /// Keyed hashes of the member tokens.
    pub tokens: BTreeSet<[u8; 32]>,
    /// Number of confirmations.
    pub confirmations: u32,
    /// Keyed hashes of the tenants that confirmed it.
    pub tenants: BTreeSet<[u8; 32]>,
    /// Last time it blocked a hit (or was confirmed), unix seconds.
    pub last_fired: u64,
}

/// The immune system.
#[derive(Debug, Clone)]
pub struct Immune {
    keys: PromotionTable,
    classes: BTreeMap<u32, Class>,
    token_class: HashMap<[u8; 32], u32>,
    next_id: u32,
}

/// Token multiset difference of two templates (placeholders excluded).
pub fn token_diff(a: &str, b: &str) -> (Vec<String>, Vec<String>) {
    let bag = |s: &str| {
        let mut m: BTreeMap<String, i32> = BTreeMap::new();
        for t in tokens(s).into_iter().filter(|t| !t.starts_with('{')) {
            *m.entry(t).or_insert(0) += 1;
        }
        m
    };
    let (ba, bb) = (bag(a), bag(b));
    let only = |x: &BTreeMap<String, i32>, y: &BTreeMap<String, i32>| -> Vec<String> {
        x.iter()
            .flat_map(|(t, n)| {
                let extra = n - y.get(t).copied().unwrap_or(0);
                std::iter::repeat_n(t.clone(), extra.max(0) as usize)
            })
            .collect()
    };
    (only(&ba, &bb), only(&bb, &ba))
}

impl Immune {
    /// New immune system. `keys` provides the token and tenant HMACs and the sharing `k`.
    pub fn new(keys: PromotionTable) -> Self {
        Immune {
            keys,
            classes: BTreeMap::new(),
            token_class: HashMap::new(),
            next_id: 1,
        }
    }

    /// Learned classes.
    pub fn classes(&self) -> impl Iterator<Item = &Class> {
        self.classes.values()
    }

    /// Number of classes.
    pub fn len(&self) -> usize {
        self.classes.len()
    }

    /// True when no class exists.
    pub fn is_empty(&self) -> bool {
        self.classes.is_empty()
    }

    /// Restore a persisted class.
    pub fn restore(&mut self, class: Class) {
        for t in &class.tokens {
            self.token_class.insert(*t, class.id);
        }
        self.next_id = self.next_id.max(class.id + 1);
        self.classes.insert(class.id, class);
    }

    fn visible(&self, class: &Class, tenant: &[u8; 32]) -> bool {
        class.tenants.contains(tenant)
            || (class.tenants.len() >= self.keys.k && class.confirmations >= 2)
    }

    /// True when a class is shared with every tenant.
    pub fn is_shared(&self, id: u32) -> bool {
        self.classes
            .get(&id)
            .is_some_and(|c| c.tenants.len() >= self.keys.k && c.confirmations >= 2)
    }

    /// Learn from a confirmed false hit between `query` and `cached` templates.
    /// Returns the class id, or `None` when the difference is too large or empty.
    pub fn learn(&mut self, tenant: &str, query: &str, cached: &str, now: u64) -> Option<u32> {
        let (a, b) = token_diff(query, cached);
        if a.is_empty() || a.len() != b.len() || a.len() > MAX_DIFF {
            return None;
        }
        let hashes: BTreeSet<[u8; 32]> = a
            .iter()
            .chain(&b)
            .map(|t| self.keys.token_hmac(t))
            .collect();
        // Union: every existing class touched by these tokens merges into the smallest id.
        let mut ids: BTreeSet<u32> = hashes
            .iter()
            .filter_map(|h| self.token_class.get(h).copied())
            .collect();
        let id = match ids.pop_first() {
            Some(id) => id,
            None => {
                let id = self.next_id;
                self.next_id += 1;
                self.classes.insert(
                    id,
                    Class {
                        id,
                        tokens: BTreeSet::new(),
                        confirmations: 0,
                        tenants: BTreeSet::new(),
                        last_fired: now,
                    },
                );
                id
            }
        };
        for other in ids {
            if let Some(c) = self.classes.remove(&other) {
                if let Some(target) = self.classes.get_mut(&id) {
                    target.tokens.extend(c.tokens);
                    target.tenants.extend(c.tenants);
                    target.confirmations += c.confirmations;
                    target.last_fired = target.last_fired.max(c.last_fired);
                }
            }
        }
        let tenant_h = self.keys.tenant_hmac(tenant);
        if let Some(c) = self.classes.get_mut(&id) {
            c.tokens.extend(hashes.iter().copied());
            c.tenants.insert(tenant_h);
            c.confirmations += 1;
            c.last_fired = now;
            for t in &c.tokens {
                self.token_class.insert(*t, id);
            }
        }
        Some(id)
    }

    /// Learned slots of a template visible to `tenant`: class id → member token hashes present.
    fn learned(&self, template: &str, tenant: &[u8; 32]) -> BTreeMap<u32, Vec<[u8; 32]>> {
        let mut out: BTreeMap<u32, Vec<[u8; 32]>> = BTreeMap::new();
        for t in tokens(template).into_iter().filter(|t| !t.starts_with('{')) {
            let h = self.keys.token_hmac(&t);
            if let Some(id) = self.token_class.get(&h) {
                if self
                    .classes
                    .get(id)
                    .is_some_and(|c| self.visible(c, tenant))
                {
                    out.entry(*id).or_default().push(h);
                }
            }
        }
        for v in out.values_mut() {
            v.sort_unstable();
        }
        out
    }

    /// The class that tells two templates apart for `tenant`, if any.
    pub fn blocks(&self, tenant: &str, query: &str, cached: &str) -> Option<u32> {
        if self.classes.is_empty() {
            return None;
        }
        let t = self.keys.tenant_hmac(tenant);
        let (a, b) = (self.learned(query, &t), self.learned(cached, &t));
        let ids: BTreeSet<u32> = a.keys().chain(b.keys()).copied().collect();
        ids.into_iter().find(|id| a.get(id) != b.get(id))
    }

    /// Record that a class blocked a hit.
    pub fn fired(&mut self, id: u32, now: u64) {
        if let Some(c) = self.classes.get_mut(&id) {
            c.last_fired = now;
        }
    }

    /// Retire classes idle for [`DECAY_SECS`]; returns the retired ids.
    pub fn decay(&mut self, now: u64) -> Vec<u32> {
        let stale: Vec<u32> = self
            .classes
            .values()
            .filter(|c| now.saturating_sub(c.last_fired) >= DECAY_SECS)
            .map(|c| c.id)
            .collect();
        for id in &stale {
            if let Some(c) = self.classes.remove(id) {
                for t in c.tokens {
                    self.token_class.remove(&t);
                }
            }
        }
        stale
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn immune() -> Immune {
        Immune::new(PromotionTable::new([3; 32], 3))
    }

    #[test]
    fn diffs_tokens() {
        let (a, b) = token_diff(
            "price of the pro plan in {COUNTRY}",
            "price of the max plan in {COUNTRY}",
        );
        assert_eq!((a, b), (vec!["pro".to_string()], vec!["max".to_string()]));
        let (a, b) = token_diff("a b c", "a b c");
        assert!(a.is_empty() && b.is_empty());
    }

    #[test]
    fn learns_merges_and_blocks() {
        let mut im = immune();
        let pro = "price of the pro plan";
        let max = "price of the max plan";
        let ultra = "price of the ultra plan";
        assert_eq!(im.blocks("a", pro, max), None);
        let c1 = im.learn("a", pro, max, 10).unwrap();
        assert_eq!(im.blocks("a", pro, max), Some(c1));
        assert_eq!(im.blocks("a", pro, pro), None);
        assert_eq!(
            im.blocks("b", pro, max),
            None,
            "private to the tenant that confirmed it"
        );
        let c2 = im.learn("a", max, ultra, 11).unwrap();
        assert_eq!(c1, c2, "classes sharing a token merge");
        assert_eq!(im.len(), 1);
        assert_eq!(
            im.blocks("a", pro, ultra),
            Some(c1),
            "transitive after the merge"
        );
        assert!(im
            .learn(
                "a",
                "one two three four five",
                "six seven eight nine ten",
                1
            )
            .is_none());
        assert!(
            im.learn("a", "what is the pro plan", "what's the max plan", 1)
                .is_none(),
            "not a substitution"
        );
    }

    #[test]
    fn shared_after_k_tenants_and_two_confirmations() {
        let mut im = immune();
        let (pro, max) = ("price of the pro plan", "price of the max plan");
        im.learn("a", pro, max, 1);
        im.learn("b", pro, max, 1);
        assert_eq!(im.blocks("z", pro, max), None);
        let id = im.learn("c", pro, max, 1).unwrap();
        assert!(im.is_shared(id));
        assert_eq!(im.blocks("z", pro, max), Some(id));
    }

    #[test]
    fn decay_retires_stale_classes() {
        let mut im = immune();
        let id = im
            .learn("a", "price of the pro plan", "price of the max plan", 0)
            .unwrap();
        im.fired(id, 1000);
        assert!(im.decay(1000 + DECAY_SECS - 1).is_empty());
        assert_eq!(im.decay(1000 + DECAY_SECS), vec![id]);
        assert!(im.is_empty());
        assert_eq!(
            im.blocks("a", "price of the pro plan", "price of the max plan"),
            None
        );
    }
}
