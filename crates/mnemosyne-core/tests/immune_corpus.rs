//! The cache immune system on a seeded corpus with a hidden product-tier distinction.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::cell::RefCell;
use std::collections::HashMap;

use mnemosyne_core::cache::{Engine, EntryMeta};
use mnemosyne_core::conformal::Calibration;
use mnemosyne_core::corpus::{template_prompts, Prompt};
use mnemosyne_core::embed::{Embedder, HashEmbedder};
use mnemosyne_core::immune::{Immune, DECAY_SECS};
use mnemosyne_core::promotion::PromotionTable;
use mnemosyne_core::rng::Rng;
use mnemosyne_core::template::analyze;

const TIERS: [&str; 4] = ["basic", "pro", "max", "ultra"];
const PRODUCTS: [&str; 6] = ["laptop", "phone", "tablet", "camera", "printer", "router"];
const COUNTRIES: [&str; 5] = ["France", "Spain", "Germany", "Italy", "Japan"];

/// A tier question: the answer depends on the tier, but the tier word is not a slot.
fn tier_prompt(rng: &mut Rng) -> (String, (usize, usize, usize)) {
    let (t, p, c) = (rng.below(4), rng.below(6), rng.below(5));
    (
        format!(
            "What is the monthly price of the {} plan for a {} in {}?",
            TIERS[t], PRODUCTS[p], COUNTRIES[c]
        ),
        (t, p, c),
    )
}

struct Run {
    false_hits_by_antibodies: Vec<usize>,
    hits: usize,
}

/// Serve `n` queries; on every false hit, form an antibody when `learn` is set.
fn serve<K: Clone + PartialEq>(
    queries: &[(String, K)],
    emb: &HashEmbedder,
    immune: &RefCell<Immune>,
    learn: bool,
) -> Run {
    let mut engine = Engine::new(emb.dim(), Calibration::initial(0.01, 0.80, 0.80), 8);
    let mut answers: HashMap<u64, K> = HashMap::new();
    let mut run = Run {
        false_hits_by_antibodies: vec![0; 8],
        hits: 0,
    };
    let mut antibodies = 0usize;
    for (i, (q, key)) in queries.iter().enumerate() {
        let t = analyze(q);
        let v = emb.embed(&t.text);
        let blocker = |m: &EntryMeta| {
            immune
                .borrow()
                .blocks("acme", &t.text, &m.template)
                .map(|id| format!("LEARNED_{id} differs"))
        };
        let l = engine.lookup_guarded(&[1], &t.slots.key(), &v, 1, &blocker);
        match l.hit {
            Some((id, _)) => {
                run.hits += 1;
                if answers.get(&id) != Some(key) {
                    run.false_hits_by_antibodies[antibodies.min(7)] += 1;
                    if learn {
                        let cached = engine.entry(id).unwrap().template.clone();
                        if immune
                            .borrow_mut()
                            .learn("acme", &t.text, &cached, 1)
                            .is_some()
                        {
                            antibodies += 1;
                        }
                        // The wrong entry is dropped, as the proxy does.
                        engine.remove(id);
                    }
                }
            }
            None => {
                let id = i as u64 + 1;
                let meta = EntryMeta {
                    id,
                    tenant: "acme".into(),
                    namespace: 1,
                    template: t.text.clone(),
                    slots: t.slots.key(),
                    created: 0,
                    expires: u64::MAX,
                    shared: false,
                };
                engine.insert(meta, &v);
                answers.insert(id, key.clone());
            }
        }
    }
    run
}

fn embedder(extra: &[String]) -> HashEmbedder {
    let mut emb = HashEmbedder::default();
    for p in template_prompts() {
        emb.observe(&analyze(&p.text()).text);
    }
    for e in extra {
        emb.observe(&analyze(e).text);
    }
    emb
}

#[test]
fn false_hits_fall_to_zero_after_three_antibodies() {
    let mut rng = Rng::new(0x1111);
    let queries: Vec<(String, (usize, usize, usize))> =
        (0..3000).map(|_| tier_prompt(&mut rng)).collect();
    let emb = embedder(
        &queries
            .iter()
            .take(200)
            .map(|q| q.0.clone())
            .collect::<Vec<_>>(),
    );
    let without = serve(
        &queries,
        &emb,
        &RefCell::new(Immune::new(PromotionTable::new([7; 32], 3))),
        false,
    );
    let total_without: usize = without.false_hits_by_antibodies.iter().sum();
    assert!(
        total_without > 100,
        "the hidden tier distinction must cause false hits: {total_without}"
    );
    let immune = RefCell::new(Immune::new(PromotionTable::new([7; 32], 3)));
    let with = serve(&queries, &emb, &immune, true);
    println!(
        "false hits without immunity: {total_without}; by antibody count: {:?}",
        with.false_hits_by_antibodies
    );
    assert_eq!(
        with.false_hits_by_antibodies[3..].iter().sum::<usize>(),
        0,
        "no false hit after 3 antibodies"
    );
    assert!(
        immune.borrow().len() <= 3,
        "at most one learned class per antibody"
    );
}

#[test]
fn unrelated_prompts_are_not_blocked() {
    let mut rng = Rng::new(0x2222);
    let tiers: Vec<(String, (usize, usize, usize))> =
        (0..1500).map(|_| tier_prompt(&mut rng)).collect();
    let emb = embedder(
        &tiers
            .iter()
            .take(200)
            .map(|q| q.0.clone())
            .collect::<Vec<_>>(),
    );
    let immune = RefCell::new(Immune::new(PromotionTable::new([7; 32], 3)));
    serve(&tiers, &emb, &immune, true);
    assert!(!immune.borrow().is_empty());
    let mut rng = Rng::new(0x3333);
    let pool: Vec<Prompt> = (0..400).map(|_| Prompt::random(&mut rng)).collect();
    let corpus: Vec<(String, (u16, u8, u8))> = (0..4000)
        .map(|_| {
            let p = pool[rng.below(pool.len())];
            (p.text(), p.answer_key())
        })
        .collect();
    let naive = RefCell::new(Immune::new(PromotionTable::new([7; 32], 3)));
    let base = serve(&corpus, &emb, &naive, false);
    let guarded = serve(&corpus, &emb, &immune, false);
    let drop = (base.hits as f64 - guarded.hits as f64) / corpus.len() as f64;
    println!(
        "hit rate {:.4} -> {:.4}",
        base.hits as f64 / 4000.0,
        guarded.hits as f64 / 4000.0
    );
    assert!(drop <= 0.01, "hit rate dropped by {drop}");
}

#[test]
fn decay_removes_stale_classes() {
    let mut im = Immune::new(PromotionTable::new([7; 32], 3));
    let a = analyze("What is the monthly price of the pro plan for a laptop in France?").text;
    let b = analyze("What is the monthly price of the max plan for a laptop in France?").text;
    let id = im.learn("acme", &a, &b, 100).unwrap();
    assert_eq!(im.blocks("acme", &a, &b), Some(id));
    assert!(im.decay(100 + DECAY_SECS / 2).is_empty());
    assert_eq!(im.decay(100 + DECAY_SECS), vec![id]);
    assert_eq!(im.blocks("acme", &a, &b), None);
}
