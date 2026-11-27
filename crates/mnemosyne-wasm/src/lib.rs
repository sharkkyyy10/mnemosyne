//! WebAssembly bindings for the site playground: the same engine as the proxy, in the
//! browser, seeded with the cached prompts and the calibration from `corpus.json`.

use std::collections::HashMap;

use mnemosyne_core::cache::{Engine, EntryMeta};
use mnemosyne_core::conformal::Calibration;
use mnemosyne_core::corpus::template_prompts;
use mnemosyne_core::embed::{Embedder, HashEmbedder};
use mnemosyne_core::injection;
use mnemosyne_core::pii;
use mnemosyne_core::template::{analyze, Template};
use mnemosyne_core::ttl::TtlRules;
use serde::Deserialize;
use serde_json::{json, Value};
use wasm_bindgen::prelude::*;

/// Version of the core compiled into this module.
#[wasm_bindgen]
pub fn version() -> String {
    mnemosyne_core::VERSION.to_string()
}

#[derive(Deserialize)]
struct CorpusFile {
    alpha: f64,
    tau_floor: f32,
    global_tau: f32,
    dim: usize,
    taus: Vec<f32>,
    centroids_f32_le_base64: String,
    n_neg: usize,
    n_pos: usize,
    prompts: Vec<String>,
}

/// Decode standard base64.
pub fn base64_decode(s: &str) -> Option<Vec<u8>> {
    let val = |c: u8| -> Option<u32> {
        Some(match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        } as u32)
    };
    let bytes: Vec<u8> = s.bytes().filter(|c| !c.is_ascii_whitespace()).collect();
    if !bytes.len().is_multiple_of(4) {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len() / 4 * 3);
    for c in bytes.chunks(4) {
        let pad = c.iter().rev().take_while(|b| **b == b'=').count();
        let mut n = 0u32;
        for (i, b) in c.iter().enumerate() {
            let v = if *b == b'=' && i >= 4 - pad {
                0
            } else {
                val(*b)?
            };
            n = (n << 6) | v;
        }
        out.push((n >> 16) as u8);
        if pad < 2 {
            out.push((n >> 8) as u8);
        }
        if pad < 1 {
            out.push(n as u8);
        }
    }
    Some(out)
}

fn calibration(c: &CorpusFile) -> Option<Calibration> {
    let bytes = base64_decode(&c.centroids_f32_le_base64)?;
    let floats: Vec<f32> = bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|b| f32::from_le_bytes(*b))
        .collect();
    if c.dim == 0 || floats.len() != c.dim * c.taus.len() {
        return None;
    }
    let taus = floats
        .chunks(c.dim)
        .map(<[f32]>::to_vec)
        .zip(c.taus.iter().copied())
        .collect();
    Some(Calibration {
        alpha: c.alpha,
        tau_floor: c.tau_floor,
        global_tau: c.global_tau,
        taus,
        n_neg: c.n_neg,
        n_pos: c.n_pos,
        version: 1,
    })
}

/// The playground.
#[wasm_bindgen]
pub struct Playground {
    engine: Engine,
    embedder: HashEmbedder,
    texts: HashMap<u64, String>,
    ttl: TtlRules,
}

fn slots_json(t: &Template) -> Vec<Value> {
    t.slots
        .items
        .iter()
        .map(|s| {
            let text = &t.normalized.text[s.span.0..s.span.1];
            json!({
                "kind": s.kind,
                "canonical": if s.kind.is_hashed() { "hashed".to_string() } else { s.canonical.clone() },
                "text": if s.kind.is_hashed() { "•••".to_string() } else { text.to_string() },
            })
        })
        .collect()
}

#[wasm_bindgen]
impl Playground {
    /// Build from the text of `corpus.json`.
    #[wasm_bindgen(constructor)]
    pub fn new(corpus_json: &str) -> Result<Playground, JsError> {
        let file: CorpusFile =
            serde_json::from_str(corpus_json).map_err(|e| JsError::new(&e.to_string()))?;
        let cal =
            calibration(&file).ok_or_else(|| JsError::new("invalid calibration in corpus"))?;
        // The same idf as the benchmark: one document per distinct synthetic template.
        let mut embedder = HashEmbedder::default();
        for p in template_prompts() {
            embedder.observe(&analyze(&p.text()).text);
        }
        let mut engine = Engine::new(embedder.dim(), cal, 8);
        let mut texts = HashMap::new();
        for (i, prompt) in file.prompts.iter().enumerate() {
            let t = analyze(prompt);
            let id = i as u64 + 1;
            let meta = EntryMeta {
                id,
                tenant: "demo".into(),
                namespace: 1,
                template: t.text.clone(),
                slots: t.slots.key(),
                created: 0,
                expires: u64::MAX,
                shared: false,
            };
            engine.insert(meta, &embedder.embed(&t.text));
            texts.insert(id, prompt.clone());
        }
        Ok(Playground {
            engine,
            embedder,
            texts,
            ttl: TtlRules::default(),
        })
    }

    /// Number of cached prompts.
    pub fn size(&self) -> usize {
        self.engine.len()
    }

    /// Decide on a prompt; returns a JSON document.
    pub fn query(&self, prompt: &str, temperature: f64) -> String {
        let masked = pii::mask(prompt);
        let t = analyze(&masked.text);
        let inj = injection::score(prompt);
        let base = json!({
            "template": t.text,
            "slots": slots_json(&t),
            "ttl": self.ttl.classify(prompt).label(),
            "pii": masked.counts(),
            "masked": masked.text,
            "injection": { "score": inj.score, "flagged": inj.flagged(injection::DEFAULT_THRESHOLD), "matched": inj.matched },
        });
        let mut out = base;
        if prompt.trim().is_empty() {
            out["decision"] = json!("BYPASS");
            out["reason"] = json!("empty prompt");
            out["neighbours"] = json!([]);
            return out.to_string();
        }
        let vector = self.embedder.embed(&t.text);
        let lookup = self.engine.lookup(&[1], &t.slots.key(), &vector, 1);
        let neighbours: Vec<Value> = lookup
            .neighbours
            .iter()
            .take(5)
            .map(|n| {
                json!({
                    "prompt": self.texts.get(&n.id).cloned().unwrap_or_default(),
                    "similarity": (f64::from(n.sim) * 1000.0).round() / 1000.0,
                    "slots_differ": n.slot_difference,
                })
            })
            .collect();
        let (decision, reason) = if temperature > 0.7 {
            (
                "BYPASS",
                "temperature above 0.7: sampled answers are not cached".to_string(),
            )
        } else if lookup.hit.is_some() {
            ("HIT", lookup.reason.clone())
        } else {
            ("MISS", lookup.reason.clone())
        };
        out["decision"] = json!(decision);
        out["reason"] = json!(reason);
        out["tau"] = json!(if lookup.tau > 1.0 {
            Value::Null
        } else {
            json!((f64::from(lookup.tau) * 1000.0).round() / 1000.0)
        });
        out["region"] = json!(lookup.region);
        out["neighbours"] = json!(neighbours);
        out["hit"] = json!(lookup.hit.and_then(|(id, _)| self.texts.get(&id).cloned()));
        out.to_string()
    }
}

/// The k-tenant promotion rule, for the "three companies" simulation.
#[wasm_bindgen]
pub struct SharingSim {
    table: mnemosyne_core::promotion::PromotionTable,
    backend: mnemosyne_core::promotion::MemoryBackend,
}

#[wasm_bindgen]
impl SharingSim {
    /// New simulation with `k` distinct tenants needed.
    #[wasm_bindgen(constructor)]
    pub fn new(k: usize) -> SharingSim {
        SharingSim {
            table: mnemosyne_core::promotion::PromotionTable::new([0x42; 32], k),
            backend: mnemosyne_core::promotion::MemoryBackend::default(),
        }
    }

    /// A tenant misses on a prompt; returns `{"visibility", "tenants", "k", "personal_data"}`.
    pub fn observe(&mut self, tenant: &str, prompt: &str) -> String {
        let masked = pii::mask(prompt);
        let t = analyze(&masked.text);
        let slots = t.slots.key();
        let key = mnemosyne_core::promotion::PromotionKey {
            template: &t.text,
            slots: &slots,
            model: "demo",
            system_prompt_sha256: "",
        };
        let (vis, n) = self
            .table
            .observe(&mut self.backend, tenant, &key, !masked.is_clean());
        json!({ "visibility": vis, "tenants": n, "k": self.table.k, "personal_data": !masked.is_clean() }).to_string()
    }
}

/// The cache immune system, live: a false hit, an antibody, and the same attack blocked.
#[wasm_bindgen]
pub struct ImmuneDemo {
    engine: Engine,
    embedder: HashEmbedder,
    immune: mnemosyne_core::immune::Immune,
    prompts: HashMap<u64, String>,
    last_false_hit: Option<(u64, String)>,
    next: u64,
}

#[wasm_bindgen]
impl ImmuneDemo {
    /// An empty cache with its own fresh embedder (idf starts at 1.0) and a fixed 0.80
    /// threshold, so a one-word difference can slip through.
    #[wasm_bindgen(constructor)]
    pub fn new() -> ImmuneDemo {
        let embedder = HashEmbedder::default();
        ImmuneDemo {
            engine: Engine::new(embedder.dim(), Calibration::initial(0.01, 0.80, 0.80), 8),
            embedder,
            immune: mnemosyne_core::immune::Immune::new(
                mnemosyne_core::promotion::PromotionTable::new([0x24; 32], 3),
            ),
            prompts: HashMap::new(),
            last_false_hit: None,
            next: 1,
        }
    }

    /// Ask a question; every distinct question has its own true answer.
    /// Returns `{"decision", "reason", "false_hit", "served"}`.
    pub fn ask(&mut self, prompt: &str) -> String {
        let t = analyze(prompt);
        let v = self.embedder.embed(&t.text);
        let immune = &self.immune;
        let blocker = |m: &EntryMeta| {
            immune
                .blocks("demo", &t.text, &m.template)
                .map(|id| format!("LEARNED_{id} differs"))
        };
        let l = self
            .engine
            .lookup_guarded(&[1], &t.slots.key(), &v, 1, &blocker);
        match l.hit {
            Some((id, sim)) => {
                let served = self.prompts.get(&id).cloned().unwrap_or_default();
                let false_hit = served != prompt;
                if false_hit {
                    self.last_false_hit = Some((id, t.text.clone()));
                }
                json!({ "decision": "HIT", "reason": format!("similarity {sim:.3} ≥ τ 0.800"), "false_hit": false_hit, "served": served }).to_string()
            }
            None => {
                let id = self.next;
                self.next += 1;
                let meta = EntryMeta {
                    id,
                    tenant: "demo".into(),
                    namespace: 1,
                    template: t.text.clone(),
                    slots: t.slots.key(),
                    created: 0,
                    expires: u64::MAX,
                    shared: false,
                };
                self.engine.insert(meta, &v);
                self.prompts.insert(id, prompt.to_string());
                json!({ "decision": "MISS", "reason": l.reason, "false_hit": false, "served": Value::Null }).to_string()
            }
        }
    }

    /// Confirm the last false hit: drop the entry and form an antibody. Returns the class name.
    pub fn confirm(&mut self) -> Option<String> {
        let (id, query) = self.last_false_hit.take()?;
        let cached = self.engine.remove(id)?.template;
        self.prompts.remove(&id);
        self.immune
            .learn("demo", &query, &cached, 1)
            .map(|c| format!("LEARNED_{c}"))
    }
}

impl Default for ImmuneDemo {
    fn default() -> Self {
        ImmuneDemo::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sharing_sim_promotes_on_the_third_tenant() {
        let mut s = SharingSim::new(3);
        let q = "What is the refund policy for France?";
        let v = |x: String| serde_json::from_str::<Value>(&x).unwrap()["visibility"].clone();
        assert_eq!(v(s.observe("a", q)), "private");
        assert_eq!(v(s.observe("a", q)), "private");
        assert_eq!(v(s.observe("b", q)), "private");
        assert_eq!(v(s.observe("c", q)), "shared");
        let mut p = SharingSim::new(3);
        for t in ["a", "b", "c"] {
            assert_eq!(v(p.observe(t, "mail jane@example.org")), "private");
        }
    }

    #[test]
    fn immune_demo_blocks_the_second_attack() {
        let mut d = ImmuneDemo::new();
        let pro = "What is the monthly price of the pro plan for a laptop in France?";
        let max = "What is the monthly price of the max plan for a laptop in France?";
        let v = |x: String| serde_json::from_str::<Value>(&x).unwrap();
        assert_eq!(v(d.ask(pro))["decision"], "MISS");
        let hit = v(d.ask(max));
        assert_eq!(hit["decision"], "HIT");
        assert_eq!(hit["false_hit"], true);
        assert!(d.confirm().unwrap().starts_with("LEARNED_"));
        assert_eq!(v(d.ask(pro))["decision"], "MISS");
        let blocked = v(d.ask(max));
        assert_eq!(blocked["decision"], "MISS");
        assert!(blocked["reason"].as_str().unwrap().starts_with("LEARNED_"));
        assert_eq!(v(d.ask(pro))["decision"], "HIT");
    }

    #[test]
    fn base64_round_trip() {
        assert_eq!(base64_decode("Zm9vYmFy").unwrap(), b"foobar");
        assert_eq!(base64_decode("Zm8=").unwrap(), b"fo");
        assert_eq!(base64_decode("Zg==").unwrap(), b"f");
        assert!(base64_decode("Zg=").is_none());
    }

    #[test]
    fn playground_on_the_committed_corpus() {
        let text = include_str!("../../../site/public/demo/corpus.json");
        let p = Playground::new(text).unwrap();
        assert_eq!(p.size(), 300);
        let hit: Value =
            serde_json::from_str(&p.query("What is the refund policy for France?", 0.0)).unwrap();
        assert_eq!(hit["decision"], "HIT", "{hit}");
        let miss: Value =
            serde_json::from_str(&p.query("What is the refund policy for Spain?", 0.0)).unwrap();
        assert_eq!(miss["decision"], "MISS");
        assert!(
            miss["reason"]
                .as_str()
                .unwrap()
                .starts_with("COUNTRY differs: ES ≠ FR"),
            "{miss}"
        );
        let hot: Value =
            serde_json::from_str(&p.query("What is the refund policy for France?", 1.0)).unwrap();
        assert_eq!(hot["decision"], "BYPASS");
        let pii: Value = serde_json::from_str(&p.query("mail jane@example.org", 0.0)).unwrap();
        assert!(!pii.to_string().contains("jane"));
    }
}
