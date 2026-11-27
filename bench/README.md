# Benchmark

Every number on the site and in the README comes from the files this benchmark writes:

```bash
cargo run --release -p mnemosyne-proxy -- bench \
  --out site/public/demo/bench.json \
  --constellation site/public/demo/constellation.json
```

(`cargo run --release -p mnemosyne-proxy --bin bench` does the same with the default paths.)

| File | Deterministic | Content |
|---|---|---|
| `bench.json` | yes (same SHA-256 on every run) | false-hit rates, recall, hit rates |
| `constellation.json` | yes | 2D PCA of 2,000 prompt templates with their calibration regions |
| `corpus.json` | yes | the 300 cached prompts and the α = 0.01 calibration used by the site playground |
| `latency.json` | no (wall-clock) | added latency per request on the machine that ran it |

## Corpus

The corpus generator lives in `crates/mnemosyne-core/src/corpus.rs`: 24 topics × 10 products = 240
intents, 6 paraphrase frames, 40 countries, 10 amounts and 10 dates, all from fixed seeds. An
answer depends on the intent and the slot values, never on the wording.

## Sections of `bench.json`

- **guarantee**: thresholds calibrated on 20,000 labelled pairs and measured on 20,000 independent
  pairs from the same distribution. This checks the conformal bound itself.
- **baselines**: a fixed threshold of 0.90 with slot-aware keys, and the same without slots (raw
  prompt embeddings, where "France" and "Spain" are just two words).
- **stream**: a Zipf-distributed stream of 10,000 questions served by a cache that starts empty,
  with thresholds calibrated on the random pairs above. The neighbour a real lookup finds is not
  distributed like a random pair, so this section shows the bound does not transfer.
- **deployment**: what the proxy actually does. Shadow labels are collected on one stream (every
  lookup whose best equal-slot candidate is above the floor), thresholds are calibrated on them,
  and an independent stream is served. This is the number to quote.
