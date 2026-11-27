# Mnemosyne

> **The cache that knows France isn't Spain.** Every repeated question you don't pay for twice is margin.

A self-hosted proxy between your applications and any chat-completions-compatible API. When a prompt
means the same thing **and** carries the same facts as one already answered, Mnemosyne serves the
stored answer instead of paying for a new call, with a false-hit rate you choose, measure and bound.

**Live site and playground:** <https://mnemosyne.shantpaulchanditala.workers.dev>

![Mnemosyne](site/public/og.png)

## Measured results

From [`site/public/demo/bench.json`](site/public/demo/bench.json), a deterministic benchmark on a
synthetic corpus (240 intents × 6 paraphrase frames × 40 countries, amounts and dates;
`mnemosyne bench` regenerates it byte for byte). Thresholds calibrated on shadow labels from 50,000
queries, then 10,000 independent live queries served:

| configuration | hit rate | false hits | false hits per negative lookup (95% CI) |
|---|---|---|---|
| slots + conformal, α = 0.05 | 75.6% | 4 | 2.92% [1.14%, 7.27%] |
| **slots + conformal, α = 0.01** | **73.4%** | **0** | 0.00% [0.00%, 2.79%] |
| slots + conformal, α = 0.001 | 0.0% | 0 | not enough labels to certify a hit |
| slots + fixed threshold 0.90 | 73.3% | 0 | 0.00% [0.00%, 2.79%] |
| no slots + fixed threshold 0.90 | 75.4% | 20 | 1.10% [0.71%, 1.69%] |

On held-out labelled pairs, the measured false-hit rate is 0.84% at α = 0.01 (Wilson 95%:
0.68%–1.04%) and 3.21% at α = 0.05. Added latency per request (slot extraction, template, embedding
and exact top-8 lookup) was 0.11 ms at the median and 0.15 ms at p99 on the benchmark machine
([`latency.json`](site/public/demo/latency.json), not reproducible bit for bit). The exact index
answers top-8 over 100,000 × 512-dimensional vectors in 3.6 ms at the median on one laptop core,
against 13.1 ms for a brute-force scan ([`bench/index_bench.txt`](bench/index_bench.txt), from
`cargo run --release -p mnemosyne-core --example index_bench`; timings vary by machine).

## Quickstart

```bash
# 1. Download a binary from https://github.com/sharkkyyy10/mnemosyne/releases (or: cargo build --release)
# 2. Secrets come from the environment, never from the config file
export MNEMOSYNE_MASTER_KEY=$(openssl rand -hex 32)   # per-tenant encryption keys derive from it
export MNEMOSYNE_UPSTREAM_KEY=...                       # your provider's API key
export MNEMOSYNE_ADMIN_TOKEN=$(openssl rand -hex 16)    # for /admin/*
# 3. Point examples/mnemosyne.toml at your provider (upstream.base_url) and run
mnemosyne serve --config examples/mnemosyne.toml

curl http://127.0.0.1:8080/v1/chat/completions \
  -H "Authorization: Bearer change-me-acme" -H "Content-Type: application/json" \
  -d '{"model":"small-model","temperature":0,"messages":[{"role":"user","content":"What is the refund policy for France?"}]}'
```

The first call answers `X-Mnemosyne: miss`, the second `X-Mnemosyne: hit` with
`X-Mnemosyne-Similarity`. Ask about Spain and you get a miss with
`X-Mnemosyne-Reason: COUNTRY differs: ES ≠ FR`. Other commands:

```bash
mnemosyne inspect "Can I cancel without a fee in France before 12 March 2026?"   # template, slots, TTL, PII
mnemosyne calibrate --pairs pairs.jsonl --alpha 0.01                             # offline calibration
mnemosyne bench                                                                  # regenerate every published number
```

Routes: `POST /v1/chat/completions` (streaming supported), `GET /healthz`, `GET /metrics`
(Prometheus), `GET /stats` (hits, misses, live false-hit estimate with a Wilson interval, savings,
latency), `POST /admin/flush?tenant=`, `POST /admin/recalibrate`.

## How it works

1. **Mask.** E-mails, phone numbers, IBANs (mod-97), card numbers (Luhn) and French social-security
   numbers are replaced by placeholders such as `[EMAIL_1]` before anything leaves your network, and
   restored in the answer. The cache only ever holds masked answers.
2. **Split.** The prompt becomes a *template* (its meaning) and *slots* (its exact facts): numbers,
   money, dates in English and French, ISO countries and demonyms, negations, identifiers and hashed
   personal values. `refund policy for {COUNTRY}` + `COUNTRY=FR`.
3. **Embed** the template inside your company: the built-in deterministic hashing embedder, or your
   own embedding service over HTTP.
4. **Search** an exact index restricted to the tenant's namespace (model, system prompt, earlier
   turns and temperature bucket are part of the key).
5. **Decide.** A hit needs equal slots **and** similarity ≥ τ for the query's region of embedding
   space.
6. **Verify.** A seeded sample of lookups is labelled: hits are re-asked upstream in the background,
   near misses compare the fresh answer with the cached candidate for free. Thresholds are
   recalibrated every 200 labels.

### The guarantee

Thresholds are Mondrian split-conformal quantiles: per region (k-means on template embeddings,
k = min(64, ⌊√n⌋)), τ is the ⌈(n+1)(1−α)⌉-th smallest similarity among *negative* pairs (equal
slots, different answers), floored at 0.80. **Under exchangeability between calibration labels and
future lookups, a new negative pair clears τ with probability at most α.** The stored threshold is the
next float above the quantile, so ties cannot break the bound, and a region with too few negatives to
certify anything never hits.

The benchmark shows why the labels must come from your own lookups: thresholds calibrated on random
labelled pairs gave 9.2% false hits per negative lookup at α = 0.01 in the traffic simulation,
because the neighbour a real lookup finds is not distributed like a random pair. Shadow labels sample
real lookups on both sides of the threshold, which is what the bound needs.

The error-guarantee idea comes from [vCache](https://arxiv.org/abs/2502.03771) (ICLR 2026), which
learns per-prompt thresholds; the conformal variant here is our implementation choice.

## The shared cache that can't leak

Sharing answers across tenants raises everyone's hit rate but invites probing: a fast answer tells
you somebody else asked. Mnemosyne's **crowd-proven sharing** resolves that trade-off:

- **k-tenant promotion.** Every entry starts private. It becomes shared only when at least `k`
  distinct tenants (default 3) have independently missed on the same
  `(template, canonical slots, model, system prompt)` key, counted as HMACs under a server secret
  (`promotions(key_hmac, tenant_hmac)`, `COUNT(DISTINCT tenant_hmac)`). Shared answers are, by
  construction, answers to questions many organisations ask. Prompts with any personal-data finding
  and follow-up turns are never eligible.
- **Latency padding.** A hit on a shared entry is delayed to a latency sampled from the asking
  tenant's own last 512 misses (per model and streaming mode) and labelled `X-Mnemosyne: miss`.
  Same-tenant hits stay fast. In the test suite, over 200 trials against a jittered upstream, a
  two-sample Kolmogorov–Smirnov test cannot tell padded shared hits from that tenant's misses at
  p < 0.01.

Twelve tenants drawing from the same question popularity ([`bench.json`](site/public/demo/bench.json),
section `sharing`):

| configuration | hit rate | shared entries | false hits |
|---|---|---|---|
| private caches only | 57.4% | 0 | 0 |
| sharing, k = 2 | 72.8% | 1808 | 0 |
| **sharing, k = 3** | **68.2%** | 999 | 0 |
| sharing, k = 5 | 63.0% | 461 | 0 |

Config: `[sharing] enabled = true, k = 3, pad_cross_tenant = true`. Metrics: `shared_entries`,
`cross_tenant_hits`, `padding_ms_p50`.

**Closest work:** [vCache](https://arxiv.org/abs/2502.03771) (per-prompt learned thresholds with
error-rate guarantees), [MeanCache](https://arxiv.org/abs/2403.02694) (federated similarity model for
privacy), [SafeKV](https://arxiv.org/abs/2508.08438) (selective cross-tenant KV-cache sharing), the
timing attacks on shared caches ([The Early Bird Catches the Leak](https://arxiv.org/abs/2409.20002),
[InputSnatch](https://arxiv.org/abs/2411.18191)) and the
[key-collision attack paper](https://arxiv.org/abs/2601.23088), which recommends per-user isolation
and calls the performance and security trade-off hard to avoid. We found no direct prior art for
crowd-proven sharing in our searches (November 2026); treat its novelty as a hypothesis.

## The cache immune system

Some distinctions are in no slot grammar: "pro" and "max" plans are one word apart. Every confirmed
false hit (from shadow verification or `POST /admin/false-hit`) becomes an **antibody**: the two
templates are diffed token by token, and a substitution of one or two tokens on each side becomes a
learned slot class (`LEARNED_n = {pro, max, ultra}`, merged with union-find). Prompts that differ
only inside a class never hit each other again, across the tenant. Antibodies confirmed by `k`
tenants with at least two confirmations are shared, as keyed hashes of the tokens, never the tokens.
A class that blocks nothing for 90 days is retired.

On a seeded corpus with a hidden product-tier distinction under a fixed 0.80 threshold
([`bench.json`](site/public/demo/bench.json), section `immune`, 3,333 queries):
2,748 false hits without immunity; with it, false hits before the 1st,
2nd and 3rd antibody were 1, 1, 1, and
0 after. The hit rate on unrelated prompts was
88.06% before and 88.06% after.

It is on by default (`moonshot = true`; set `moonshot = false` to turn it off). Closest work:
[MVR-cache](https://arxiv.org/abs/2605.24914) (learned prompt segmentation for semantic caching) and
[vCache](https://arxiv.org/abs/2502.03771) (learned per-prompt thresholds). We found no direct prior
art for learning slot classes from verified false hits in our searches (November 2026); treat it as
a hypothesis.

## Honest limits

- The hashing embedder is lexical: only 26.8% of paraphrase pairs clear the α = 0.01 threshold in the
  benchmark. Most savings come from repeated wording. A neural embedder raises recall.
- The bound assumes exchangeability. When traffic shifts, thresholds lag until new labels arrive, and
  labels arrive only as fast as `shadow_rate` allows.
- A region needs about 1/α negative labels before it can certify a hit: at α = 0.001 the benchmark
  never hits.
- In the benchmark, a fixed threshold of 0.90 with slot-aware keys did as well as α = 0.01. The value
  of calibration is that you do not have to guess 0.90 on your data, and that `/stats` measures it.
- Requests without a `temperature` are treated as temperature 1 (the usual provider default) and
  bypass the cache; set `cache.default_temperature` to change that. Tool calls, `n > 1`,
  non-text content and temperatures above 0.7 always bypass.
- Padding hides timing, not budgets: a shared hit is not charged to the asking tenant. k-anonymity
  with k = 3 still tells a prober, through the answer itself, that the question is common.
- All published numbers come from a synthetic corpus.

## Privacy

Prompts go only to the upstream you configure, after masking. Templates, slots, vectors and answers
are sealed with AES-256-GCM under a key per tenant (`HKDF-SHA256(master, tenant)`), with associated
data binding each value to its row. Logs carry counts, never prompt or answer text. The hashing
seed derives from the master key, so the stored idf table cannot be reversed with a dictionary. The
site makes no third-party requests and the playground runs in your browser.

## Development

```bash
bash scripts/setup.sh    # once: Rust components, wasm target, site dependencies, Playwright
bash scripts/check.sh    # the quality gate: fmt, clippy -D warnings, tests, wasm, site, deploy dry run
```

Workspace: `crates/mnemosyne-core` (pure logic, WebAssembly-compatible), `crates/mnemosyne-proxy`
(the `mnemosyne` binary), `crates/mnemosyne-wasm` (playground bindings), `site/` (Vite + TypeScript).
See [CONTRIBUTING.md](CONTRIBUTING.md), [SECURITY.md](SECURITY.md) and [bench/README.md](bench/README.md).

## License

MIT
