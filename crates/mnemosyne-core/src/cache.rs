//! The cache decision engine: entries, the index, the calibration and the hit rule.
//!
//! The engine is pure and synchronous. It never sees answers or raw prompts, only template
//! texts, slot keys and vectors; the proxy keeps the encrypted answers. The WebAssembly
//! playground runs the same engine in the browser.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::conformal::Calibration;
use crate::index::{FlatIndex, VectorIndex};
use crate::slots::{describe_difference, SlotKey};

/// What the engine knows about a stored answer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EntryMeta {
    /// Random entry id.
    pub id: u64,
    /// Owning tenant (`*` for shared entries).
    pub tenant: String,
    /// Scope namespace.
    pub namespace: u64,
    /// Template text.
    pub template: String,
    /// Slot key.
    pub slots: SlotKey,
    /// Creation time (unix seconds).
    pub created: u64,
    /// Expiry time (unix seconds).
    pub expires: u64,
    /// True for an entry in the shared commons.
    pub shared: bool,
}

/// A neighbour considered during a lookup.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Neighbour {
    /// Entry id.
    pub id: u64,
    /// Template similarity.
    pub sim: f32,
    /// The neighbour's template text.
    pub template: String,
    /// Why the slots differ, or `None` when they are equal.
    pub slot_difference: Option<String>,
    /// True for a shared entry.
    pub shared: bool,
}

/// Result of a lookup.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Lookup {
    /// The hit, if any: entry id and similarity.
    pub hit: Option<(u64, f32)>,
    /// Threshold for the query's region.
    pub tau: f32,
    /// Region index, when the calibration has regions.
    pub region: Option<usize>,
    /// Neighbours, best first (live entries only).
    pub neighbours: Vec<Neighbour>,
    /// The best neighbour with equal slots, hit or not.
    pub best_equal: Option<(u64, f32)>,
    /// Human-readable reason for the decision.
    pub reason: String,
}

/// The engine.
#[derive(Debug, Clone)]
pub struct Engine {
    index: FlatIndex,
    entries: HashMap<u64, EntryMeta>,
    /// Current calibration.
    pub calibration: Calibration,
    /// Neighbours examined per namespace.
    pub top_k: usize,
}

impl Engine {
    /// Empty engine.
    pub fn new(dim: usize, calibration: Calibration, top_k: usize) -> Self {
        Engine {
            index: FlatIndex::new(dim),
            entries: HashMap::new(),
            calibration,
            top_k: top_k.max(1),
        }
    }

    /// Number of entries.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// True when empty.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Metadata of an entry.
    pub fn entry(&self, id: u64) -> Option<&EntryMeta> {
        self.entries.get(&id)
    }

    /// Exact stored vector of an entry.
    pub fn vector(&self, id: u64) -> Option<&[f32]> {
        self.index.vector(id)
    }

    /// Number of shared entries.
    pub fn shared_count(&self) -> usize {
        self.entries.values().filter(|e| e.shared).count()
    }

    /// Insert or replace an entry; returns false on a vector dimension mismatch.
    pub fn insert(&mut self, meta: EntryMeta, vector: &[f32]) -> bool {
        if !self.index.insert(meta.id, meta.namespace, vector) {
            return false;
        }
        self.entries.insert(meta.id, meta);
        true
    }

    /// Id of an entry with exactly this namespace, template and slots.
    pub fn find_exact(&self, namespace: u64, template: &str, slots: &SlotKey) -> Option<u64> {
        self.entries
            .values()
            .find(|e| e.namespace == namespace && e.template == template && &e.slots == slots)
            .map(|e| e.id)
    }

    /// Remove an entry.
    pub fn remove(&mut self, id: u64) -> Option<EntryMeta> {
        self.index.remove(id);
        self.entries.remove(&id)
    }

    /// Remove every entry of a tenant; returns the removed ids.
    pub fn remove_tenant(&mut self, tenant: &str) -> Vec<u64> {
        let ids: Vec<u64> = self
            .entries
            .values()
            .filter(|e| e.tenant == tenant)
            .map(|e| e.id)
            .collect();
        for id in &ids {
            self.remove(*id);
        }
        ids
    }

    /// Remove expired entries; returns their ids.
    pub fn purge(&mut self, now: u64) -> Vec<u64> {
        let ids: Vec<u64> = self
            .entries
            .values()
            .filter(|e| e.expires <= now)
            .map(|e| e.id)
            .collect();
        for id in &ids {
            self.remove(*id);
        }
        ids
    }

    /// Look up a query in `namespaces` (searched in order: private first, then shared).
    ///
    /// A hit needs equal slots and `similarity ≥ τ(region of the query)`. Within a
    /// namespace, the most similar equal-slot candidate is the one considered.
    pub fn lookup(&self, namespaces: &[u64], slots: &SlotKey, vector: &[f32], now: u64) -> Lookup {
        self.lookup_guarded(namespaces, slots, vector, now, &|_| None)
    }

    /// Like [`Engine::lookup`], with an extra guard: when `blocker` returns a reason for a
    /// candidate, that candidate is treated as having different slots (the cache immune
    /// system's learned slot classes plug in here).
    pub fn lookup_guarded(
        &self,
        namespaces: &[u64],
        slots: &SlotKey,
        vector: &[f32],
        now: u64,
        blocker: &dyn Fn(&EntryMeta) -> Option<String>,
    ) -> Lookup {
        let tau = self.calibration.tau_for(vector);
        let region = self.calibration.cluster_of(vector);
        let mut neighbours = Vec::new();
        let mut hit = None;
        let mut best_equal: Option<(u64, f32)> = None;
        for &ns in namespaces {
            for (id, sim) in self.index.top_k(vector, self.top_k, Some(ns)) {
                let Some(meta) = self.entries.get(&id) else {
                    continue;
                };
                if meta.expires <= now {
                    continue;
                }
                let slot_difference =
                    describe_difference(slots, &meta.slots).or_else(|| blocker(meta));
                if slot_difference.is_none() {
                    if best_equal.is_none_or(|(_, s)| sim > s) {
                        best_equal = Some((id, sim));
                    }
                    if hit.is_none() && sim >= tau {
                        hit = Some((id, sim));
                    }
                }
                neighbours.push(Neighbour {
                    id,
                    sim,
                    template: meta.template.clone(),
                    slot_difference,
                    shared: meta.shared,
                });
            }
            if hit.is_some() {
                break;
            }
        }
        neighbours.sort_by(|a, b| b.sim.total_cmp(&a.sim).then(a.id.cmp(&b.id)));
        let reason = match (hit, best_equal) {
            (Some((_, sim)), _) => format!("slots equal and similarity {sim:.3} ≥ τ {tau:.3}"),
            (None, _) if neighbours.is_empty() => "nothing cached in this scope yet".to_string(),
            (None, best) => {
                let blocked = neighbours
                    .iter()
                    .find(|n| n.sim >= tau && n.slot_difference.is_some());
                match (blocked, best) {
                    (Some(n), _) => n.slot_difference.clone().unwrap_or_default(),
                    (None, Some((_, sim))) => {
                        if tau > 1.0 {
                            "this region has too few labels to certify any hit".to_string()
                        } else {
                            format!("similarity {sim:.2} < τ {tau:.2} for this region")
                        }
                    }
                    (None, None) => neighbours[0].slot_difference.clone().unwrap_or_default(),
                }
            }
        };
        Lookup {
            hit,
            tau,
            region,
            neighbours,
            best_equal,
            reason,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::embed::{Embedder, HashEmbedder};
    use crate::template::analyze;

    fn engine_with(prompts: &[&str]) -> (Engine, HashEmbedder) {
        let mut emb = HashEmbedder::default();
        for p in prompts {
            emb.observe(&analyze(p).text);
        }
        let mut e = Engine::new(emb.dim(), Calibration::initial(0.01, 0.9, 0.8), 8);
        for (i, p) in prompts.iter().enumerate() {
            let t = analyze(p);
            let meta = EntryMeta {
                id: i as u64 + 1,
                tenant: "a".into(),
                namespace: 1,
                template: t.text.clone(),
                slots: t.slots.key(),
                created: 0,
                expires: 100,
                shared: false,
            };
            assert!(e.insert(meta, &emb.embed(&t.text)));
        }
        (e, emb)
    }

    fn ask(e: &Engine, emb: &HashEmbedder, q: &str, now: u64) -> Lookup {
        let t = analyze(q);
        e.lookup(&[1], &t.slots.key(), &emb.embed(&t.text), now)
    }

    #[test]
    fn france_is_not_spain() {
        let (e, emb) = engine_with(&["What is the refund policy for France?"]);
        let hit = ask(&e, &emb, "What is the refund policy for France?", 10);
        assert_eq!(hit.hit.map(|h| h.0), Some(1));
        let miss = ask(&e, &emb, "What is the refund policy for Spain?", 10);
        assert_eq!(miss.hit, None);
        assert_eq!(miss.reason, "COUNTRY differs: ES ≠ FR");
    }

    #[test]
    fn low_similarity_is_explained_and_expiry_respected() {
        let (e, emb) = engine_with(&["What is the refund policy for France?"]);
        let l = ask(
            &e,
            &emb,
            "Could you list every warranty clause for France",
            10,
        );
        assert_eq!(l.hit, None);
        assert!(l.reason.starts_with("similarity"), "{}", l.reason);
        assert!(ask(&e, &emb, "What is the refund policy for France?", 100)
            .hit
            .is_none());
    }

    #[test]
    fn namespaces_isolate_and_purge_removes() {
        let (mut e, emb) = engine_with(&["What is the refund policy for France?"]);
        let t = analyze("What is the refund policy for France?");
        assert!(e
            .lookup(&[2], &t.slots.key(), &emb.embed(&t.text), 10)
            .hit
            .is_none());
        assert_eq!(e.purge(100), vec![1]);
        assert!(e.is_empty());
        let (mut e, _) = engine_with(&["a b c", "d e f"]);
        assert_eq!(e.remove_tenant("a").len(), 2);
        assert_eq!(e.len(), 0);
    }
}
