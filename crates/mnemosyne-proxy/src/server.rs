//! HTTP surface and request flow.

use std::collections::HashMap;
use std::num::NonZeroUsize;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use axum::body::{Body, Bytes};
use axum::extract::{DefaultBodyLimit, Query, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;
use lru::LruCache;
use mnemosyne_core::cache::{Engine, EntryMeta, Lookup};
use mnemosyne_core::conformal::Calibration;
use mnemosyne_core::embed::{Embedder, HashEmbedder};
use mnemosyne_core::immune::Immune;
use mnemosyne_core::injection;
use mnemosyne_core::injection::InjectionAction;
use mnemosyne_core::pii::Masked;
use mnemosyne_core::promotion::{PromotionKey, PromotionTable, Visibility};
use mnemosyne_core::rng::Rng;
use mnemosyne_core::template::{analyze, Scope, TemperatureBucket, Template};
use mnemosyne_core::ttl::TtlRules;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use crate::budget::{budget_micro_eur, cost_micro_eur, month_key};
use crate::config::{Config, EmbedderKind, Secrets};
use crate::embedder::HttpEmbedder;
use crate::metrics::{add, inc, Metrics};
use crate::padding::{pad_until, Padding};
use crate::request::{prepare, Prepared, Reject};
use crate::store::{Crypto, Store};
use crate::upstream::Upstream;

/// Unix time in seconds.
pub fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Random 64-bit id.
pub fn random_u64() -> u64 {
    getrandom::u64().unwrap_or_else(|_| {
        let t = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        (t as u64) ^ 0x9E37_79B9_7F4A_7C15
    })
}

/// Shared server state.
pub struct AppState {
    /// Configuration.
    pub config: Config,
    /// Secrets.
    pub secrets: Secrets,
    /// The decision engine.
    pub engine: RwLock<Engine>,
    /// The database.
    pub store: Mutex<Store>,
    /// The hash embedder (also the fallback of the HTTP embedder).
    pub hash: RwLock<HashEmbedder>,
    /// The HTTP embedder, when configured.
    pub http_embedder: Option<HttpEmbedder>,
    /// Upstream client.
    pub upstream: Upstream,
    /// Counters.
    pub metrics: Metrics,
    /// TTL rules.
    pub ttl: TtlRules,
    /// The cache immune system (learned slot classes).
    pub immune: Mutex<Immune>,
    /// Crowd-proven sharing rule.
    pub promotion: PromotionTable,
    /// Miss-latency reservoirs for padding cross-tenant hits.
    pub padding: Padding,
    padding_rng: Mutex<Rng>,
    /// Seeded shadow sampler.
    pub shadow_rng: Mutex<Rng>,
    /// Labels since the last recalibration.
    pub labels_since: AtomicU64,
    tenants_by_key: HashMap<[u8; 32], String>,
    embed_cache: Mutex<LruCache<String, Vec<f32>>>,
    idf_pending: AtomicU64,
}

fn sha256(s: &str) -> [u8; 32] {
    Sha256::digest(s.as_bytes()).into()
}

/// Lock helpers that recover from a poisoned lock instead of panicking.
macro_rules! lock {
    ($m:expr) => {
        $m.lock().unwrap_or_else(|e| e.into_inner())
    };
}
macro_rules! read {
    ($m:expr) => {
        $m.read().unwrap_or_else(|e| e.into_inner())
    };
}
macro_rules! write {
    ($m:expr) => {
        $m.write().unwrap_or_else(|e| e.into_inner())
    };
}
pub(crate) use {lock, read, write};

impl AppState {
    /// Build the state: open the store, load the calibration, idf and live entries.
    pub fn new(config: Config, secrets: Secrets) -> Result<Arc<AppState>> {
        let crypto = Crypto::new(secrets.master_key);
        let store = Store::open(Path::new(&config.server.database), crypto.clone())?;
        let mut tenants_by_key = HashMap::new();
        for (name, t) in &config.tenants {
            for k in &t.api_keys {
                tenants_by_key.insert(sha256(k), name.clone());
            }
            for h in &t.api_key_sha256 {
                let bytes = hex::decode(h).context("api_key_sha256 must be hex")?;
                let arr: [u8; 32] = bytes
                    .try_into()
                    .map_err(|_| anyhow::anyhow!("api_key_sha256 must be 32 bytes"))?;
                tenants_by_key.insert(arr, name.clone());
            }
        }
        // The hashing seed is derived from the master key, so stored feature hashes
        // (the idf table) cannot be reversed with a public dictionary.
        let seed_bytes = crypto.derive("embedder-seed");
        let seed = u64::from_le_bytes([
            seed_bytes[0],
            seed_bytes[1],
            seed_bytes[2],
            seed_bytes[3],
            seed_bytes[4],
            seed_bytes[5],
            seed_bytes[6],
            seed_bytes[7],
        ]);
        let mut hash = HashEmbedder::new(config.embedder.dim, seed);
        hash.idf = store.idf()?;
        let calibration = store.calibration()?.unwrap_or_else(|| {
            Calibration::initial(
                config.cache.alpha,
                config.cache.initial_tau,
                config.cache.tau_floor,
            )
        });
        let mut engine = Engine::new(hash.dim(), calibration, config.cache.top_k);
        let now = now_secs();
        let (entries, failed) = store.load_entries(now)?;
        if failed > 0 {
            tracing::warn!(
                failed,
                "entries could not be decrypted (wrong master key?) and were skipped"
            );
        }
        for e in entries {
            engine.insert(e.meta, &e.vector);
        }
        let mut immune = Immune::new(PromotionTable::new(
            crypto.derive("immune"),
            config.sharing.k,
        ));
        for class in crate::immune_hook::load(&store)? {
            immune.restore(class);
        }
        let http_embedder = match config.embedder.kind {
            EmbedderKind::Http => Some(HttpEmbedder::new(
                &config.embedder.url,
                config.embedder.timeout_ms,
                config.embedder.dim,
            )?),
            EmbedderKind::Hash => None,
        };
        let upstream = Upstream::new(&config.upstream, secrets.upstream_key.clone())?;
        let ttl = TtlRules::new(&config.ttl.volatile, &config.ttl.static_)
            .context("invalid ttl pattern")?;
        let cap =
            NonZeroUsize::new(config.cache.embedding_cache.max(1)).unwrap_or(NonZeroUsize::MIN);
        Ok(Arc::new(AppState {
            engine: RwLock::new(engine),
            store: Mutex::new(store),
            hash: RwLock::new(hash),
            http_embedder,
            upstream,
            metrics: Metrics::default(),
            ttl,
            tenants_by_key,
            embed_cache: Mutex::new(LruCache::new(cap)),
            idf_pending: AtomicU64::new(0),
            immune: Mutex::new(immune),
            promotion: PromotionTable::new(crypto.derive("promotion"), config.sharing.k),
            padding: Padding::default(),
            padding_rng: Mutex::new(Rng::new(random_u64())),
            shadow_rng: Mutex::new(Rng::new(
                config.cache.shadow_seed.unwrap_or_else(random_u64),
            )),
            labels_since: AtomicU64::new(0),
            config,
            secrets,
        }))
    }

    /// Resolve the tenant of a request.
    pub fn authenticate(&self, headers: &HeaderMap) -> Result<String, Reject> {
        let unauthorized = |m: &str| Reject::new(StatusCode::UNAUTHORIZED, "unauthorized", m);
        let key = headers
            .get("authorization")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "))
            .map(str::trim);
        let by_key = key
            .and_then(|k| self.tenants_by_key.get(&sha256(k)))
            .cloned();
        let named = headers
            .get("x-mnemosyne-tenant")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        match (named, by_key) {
            (Some(n), Some(k)) if n == k => Ok(k),
            (Some(_), Some(_)) => Err(unauthorized("the API key does not belong to this tenant")),
            (None, Some(k)) => Ok(k),
            (Some(n), None) => match self.config.tenants.get(&n) {
                Some(t) if t.api_keys.is_empty() && t.api_key_sha256.is_empty() => Ok(n),
                Some(_) => Err(unauthorized("this tenant requires its API key")),
                None => Err(unauthorized("unknown tenant")),
            },
            (None, None) => Err(unauthorized("unknown tenant")),
        }
    }

    fn admin_ok(&self, headers: &HeaderMap) -> bool {
        let Some(token) = &self.secrets.admin_token else {
            return false;
        };
        let given = headers
            .get("authorization")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "))
            .unwrap_or("");
        sha256(given).ct_eq(&sha256(token)).into()
    }

    /// Embed a template; returns the vector and the embedder label used.
    pub async fn embed(&self, text: &str) -> (Vec<f32>, &'static str) {
        if let Some(http) = &self.http_embedder {
            let key = format!("http\u{0}{text}");
            if let Some(v) = lock!(self.embed_cache).get(&key).cloned() {
                return (v, "http");
            }
            match http.embed(text).await {
                Ok(v) => {
                    lock!(self.embed_cache).put(key, v.clone());
                    return (v, "http");
                }
                Err(e) => {
                    inc(&self.metrics.embed_fallbacks);
                    tracing::warn!(error = %e, "embedding service unavailable, using the hash embedder");
                }
            }
        }
        let key = format!("hash\u{0}{text}");
        if let Some(v) = lock!(self.embed_cache).get(&key).cloned() {
            return (v, "hash");
        }
        let v = read!(self.hash).embed(text);
        lock!(self.embed_cache).put(key, v.clone());
        (v, "hash")
    }

    /// Record a stored template in the idf table, persisting it every 50 documents.
    fn observe_idf(&self, template: &str) {
        write!(self.hash).observe(template);
        if self.idf_pending.fetch_add(1, Ordering::Relaxed) % 50 == 49 {
            self.save_idf();
        }
    }

    /// Persist the idf table now.
    pub fn save_idf(&self) {
        let idf = read!(self.hash).idf.clone();
        if let Err(e) = lock!(self.store).save_idf(&idf) {
            tracing::warn!(error = %e, "cannot save idf table");
        }
    }

    /// Remove expired entries from memory and disk.
    pub fn purge(&self) -> usize {
        let now = now_secs();
        let removed = write!(self.engine).purge(now).len();
        if let Err(e) = lock!(self.store).purge_expired(now) {
            tracing::warn!(error = %e, "purge failed");
        }
        removed
    }

    fn over_budget(&self, tenant: &str) -> bool {
        let Some(limit) = self
            .config
            .tenants
            .get(tenant)
            .and_then(|t| t.monthly_budget_eur)
        else {
            return false;
        };
        let spent = lock!(self.store)
            .spent(tenant, &month_key(now_secs()))
            .unwrap_or(0);
        spent >= budget_micro_eur(limit)
    }

    /// Record spend for a tenant.
    pub fn charge(&self, tenant: &str, cost: u64) {
        add(&self.metrics.spent_micro_eur, cost);
        if cost > 0 {
            if let Err(e) = lock!(self.store).add_spend(tenant, &month_key(now_secs()), cost) {
                tracing::warn!(error = %e, "cannot record spend");
            }
        }
    }
}

/// Everything known about a cacheable request after lookup.
pub struct Keyed {
    /// Tenant.
    pub tenant: String,
    /// Private scope.
    pub scope: Scope,
    /// Template and slots.
    pub template: Template,
    /// Template vector.
    pub vector: Vec<f32>,
    /// TTL in seconds.
    pub ttl: u64,
    /// Lookup result in the tenant's private namespace.
    pub lookup: Lookup,
    /// Hit on a shared entry, when the private lookup missed.
    pub shared_hit: Option<(u64, f32)>,
    /// True when personal data was found (never eligible for sharing).
    pub personal_data: bool,
    /// Requested model, for the promotion key.
    pub model: String,
}

/// Build the router.
pub fn router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/v1/chat/completions", post(chat))
        .route("/healthz", get(|| async { "ok" }))
        .route("/metrics", get(metrics))
        .route("/stats", get(stats))
        .route("/admin/flush", post(admin_flush))
        .route("/admin/recalibrate", post(admin_recalibrate))
        .route("/admin/false-hit", post(admin_false_hit))
        .layer(DefaultBodyLimit::max(8 * 1024 * 1024))
        .with_state(state)
}

/// JSON error response.
pub fn error_response(r: &Reject) -> Response {
    let body = json!({ "error": { "type": r.kind, "message": r.message } });
    (
        r.status,
        [("content-type", "application/json")],
        body.to_string(),
    )
        .into_response()
}

fn header(resp: &mut Response, name: &'static str, value: &str) {
    if let Ok(v) = HeaderValue::from_str(value) {
        resp.headers_mut().insert(HeaderName::from_static(name), v);
    }
}

/// Unmask every choice's message content in a completion body.
pub fn unmask_completion(v: &mut Value, masked: &Masked) {
    if masked.is_clean() {
        return;
    }
    if let Some(choices) = v.get_mut("choices").and_then(Value::as_array_mut) {
        for c in choices {
            if let Some(Value::String(s)) = c.get_mut("message").and_then(|m| m.get_mut("content"))
            {
                *s = masked.unmask(s);
            }
        }
    }
}

/// True when an upstream completion may be cached.
pub fn storable(v: &Value) -> bool {
    let Some(choices) = v.get("choices").and_then(Value::as_array) else {
        return false;
    };
    !choices.is_empty()
        && choices.iter().all(|c| {
            c.get("finish_reason").and_then(Value::as_str) == Some("stop")
                && c.get("message").is_some_and(|m| {
                    m.get("tool_calls").is_none_or(Value::is_null)
                        && m.get("function_call").is_none_or(Value::is_null)
                })
        })
}

/// Answer text of a completion (first choice).
pub fn answer_text(v: &Value) -> String {
    v.pointer("/choices/0/message/content")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

async fn chat(State(st): State<Arc<AppState>>, headers: HeaderMap, body: Bytes) -> Response {
    match chat_inner(&st, &headers, body).await {
        Ok(r) => r,
        Err(r) => {
            inc(&st.metrics.rejected);
            error_response(&r)
        }
    }
}

async fn chat_inner(
    st: &Arc<AppState>,
    headers: &HeaderMap,
    body: Bytes,
) -> Result<Response, Reject> {
    let started = Instant::now();
    let tenant = st.authenticate(headers)?;
    let value: Value = serde_json::from_slice(&body).map_err(|_| {
        Reject::new(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            "body is not valid JSON",
        )
    })?;
    let no_store = headers
        .get("cache-control")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.contains("no-store"))
        || headers.get("x-mnemosyne-bypass").is_some();
    let prepared = prepare(value, st.config.pii.mode, &st.config.cache, no_store)?;
    add(
        &st.metrics.pii_masked,
        prepared.masked.findings.len() as u64,
    );

    let report = injection::score(&prepared.prompt);
    let flagged = report.flagged(st.config.injection.threshold);
    if flagged {
        inc(&st.metrics.injection_flagged);
        if st.config.injection.action == InjectionAction::Block {
            return Err(Reject::new(
                StatusCode::BAD_REQUEST,
                "prompt_injection",
                format!("blocked by injection rules: {}", report.matched.join(", ")),
            ));
        }
    }

    let mut resp = if let Some(reason) = prepared.bypass {
        inc(&st.metrics.bypasses);
        let mut r = forward(st, &tenant, &prepared, None, started).await?;
        header(&mut r, "x-mnemosyne", "bypass");
        header(&mut r, "x-mnemosyne-reason", reason);
        r
    } else {
        let keyed = key_request(st, &tenant, &prepared).await;
        match (keyed.lookup.hit, keyed.shared_hit) {
            (Some((id, sim)), _) => {
                match serve_hit(st, &prepared, &keyed, id, sim, started).await {
                    Some(r) => r,
                    None => miss(st, &tenant, &prepared, keyed, started).await?,
                }
            }
            (None, Some((id, _))) => {
                match serve_shared_hit(st, &tenant, &prepared, &keyed, id, started).await {
                    Some(r) => r,
                    None => miss(st, &tenant, &prepared, keyed, started).await?,
                }
            }
            (None, None) => miss(st, &tenant, &prepared, keyed, started).await?,
        }
    };
    if flagged {
        header(&mut resp, "x-mnemosyne-injection", "flagged");
    }
    Ok(resp)
}

async fn miss(
    st: &Arc<AppState>,
    tenant: &str,
    prepared: &Prepared,
    keyed: Keyed,
    started: Instant,
) -> Result<Response, Reject> {
    inc(&st.metrics.misses);
    let reason = keyed.lookup.reason.clone();
    let mut r = forward(st, tenant, prepared, Some(keyed), started).await?;
    header(&mut r, "x-mnemosyne", "miss");
    header(&mut r, "x-mnemosyne-reason", &reason);
    Ok(r)
}

/// Template, vector, scope and lookup of a cacheable request.
pub async fn key_request(st: &Arc<AppState>, tenant: &str, prepared: &Prepared) -> Keyed {
    let template = analyze(&prepared.prompt);
    let (vector, embedder) = st.embed(&template.text).await;
    let scope = Scope {
        tenant: tenant.to_string(),
        model: prepared.model.clone(),
        system_prompt_sha256: prepared.system_sha.clone(),
        context_sha256: prepared.context_sha.clone(),
        temperature: TemperatureBucket::of(prepared.temperature),
        embedder: embedder.to_string(),
    };
    let ttl = st.ttl.classify(&prepared.prompt).seconds();
    let now = now_secs();
    let slots = template.slots.key();
    let fired = std::cell::RefCell::new(Vec::new());
    let (lookup, shared_hit) = {
        let immune = lock!(st.immune);
        let moonshot = st.config.moonshot && !immune.is_empty();
        let blocker = |m: &EntryMeta| -> Option<String> {
            if !moonshot {
                return None;
            }
            let id = immune.blocks(tenant, &template.text, &m.template)?;
            fired.borrow_mut().push(id);
            Some(format!("LEARNED_{id} differs"))
        };
        let engine = read!(st.engine);
        let lookup = engine.lookup_guarded(&[scope.namespace()], &slots, &vector, now, &blocker);
        let shared_hit = if lookup.hit.is_none() && st.config.sharing.enabled {
            engine
                .lookup_guarded(
                    &[scope.shared().namespace()],
                    &slots,
                    &vector,
                    now,
                    &blocker,
                )
                .hit
        } else {
            None
        };
        (lookup, shared_hit)
    };
    let fired = fired.into_inner();
    if !fired.is_empty() {
        let mut immune = lock!(st.immune);
        for id in &fired {
            immune.fired(*id, now);
        }
        add(&st.metrics.antibody_blocks, fired.len() as u64);
    }
    Keyed {
        tenant: tenant.to_string(),
        scope,
        template,
        vector,
        ttl,
        lookup,
        shared_hit,
        personal_data: !prepared.masked.is_clean(),
        model: prepared.model.clone(),
    }
}

/// Build a hit body from a stored payload: fresh id and timestamp, unmasked content.
pub fn hit_body(payload: &[u8], masked: &Masked) -> Option<Value> {
    let mut v: Value = serde_json::from_slice(payload).ok()?;
    v["id"] = Value::String(format!("chatcmpl-mn{:016x}", random_u64()));
    v["created"] = json!(now_secs());
    unmask_completion(&mut v, masked);
    Some(v)
}

async fn serve_hit(
    st: &Arc<AppState>,
    prepared: &Prepared,
    keyed: &Keyed,
    id: u64,
    sim: f32,
    started: Instant,
) -> Option<Response> {
    let owner = read!(st.engine).entry(id).map(|e| e.tenant.clone())?;
    let payload = {
        let store = lock!(st.store);
        let p = store.payload(&owner, id).ok().flatten()?;
        let _ = store.record_hit(&owner, id);
        p
    };
    let cached: Value = serde_json::from_slice(&payload).ok()?;
    let v = hit_body(&payload, &prepared.masked)?;
    inc(&st.metrics.hits);
    crate::shadow::maybe_verify_hit(st, prepared, keyed, id, sim, &cached);
    let saved = cost_micro_eur(v.get("usage"), st.config.price(&prepared.model));
    add(&st.metrics.saved_micro_eur, saved);
    let mut r = if prepared.stream {
        crate::sse::hit_response(&v)
    } else {
        (
            StatusCode::OK,
            [("content-type", "application/json")],
            v.to_string(),
        )
            .into_response()
    };
    header(&mut r, "x-mnemosyne", "hit");
    header(&mut r, "x-mnemosyne-similarity", &format!("{sim:.3}"));
    header(&mut r, "x-mnemosyne-entry", &format!("{id:016x}"));
    st.metrics
        .hit_latency
        .push(started.elapsed().as_secs_f64() * 1000.0);
    Some(r)
}

/// Serve a shared entry to another tenant: padded to a sampled miss latency and presented
/// exactly like a miss, so neither timing nor headers reveal that someone else asked.
async fn serve_shared_hit(
    st: &Arc<AppState>,
    tenant: &str,
    prepared: &Prepared,
    keyed: &Keyed,
    id: u64,
    started: Instant,
) -> Option<Response> {
    let payload = lock!(st.store)
        .payload(crate::store::SYSTEM_TENANT, id)
        .ok()
        .flatten()?;
    let v = hit_body(&payload, &prepared.masked)?;
    inc(&st.metrics.hits);
    inc(&st.metrics.cross_tenant_hits);
    add(
        &st.metrics.saved_micro_eur,
        cost_micro_eur(v.get("usage"), st.config.price(&prepared.model)),
    );
    if st.config.sharing.pad_cross_tenant {
        let target = {
            let mut rng = lock!(st.padding_rng);
            st.padding
                .sample(tenant, &prepared.model, prepared.stream, &mut rng)
        };
        let added = pad_until(started, target).await;
        st.metrics.padding.push(added);
    }
    let mut r = if prepared.stream {
        crate::sse::hit_response(&v)
    } else {
        (
            StatusCode::OK,
            [("content-type", "application/json")],
            v.to_string(),
        )
            .into_response()
    };
    header(&mut r, "x-mnemosyne", "miss");
    header(&mut r, "x-mnemosyne-reason", &keyed.lookup.reason);
    Some(r)
}

/// Forward a request upstream; store the answer when `keyed` is given and it is storable.
async fn forward(
    st: &Arc<AppState>,
    tenant: &str,
    prepared: &Prepared,
    keyed: Option<Keyed>,
    started: Instant,
) -> Result<Response, Reject> {
    if st.over_budget(tenant) {
        return Err(Reject::new(
            StatusCode::TOO_MANY_REQUESTS,
            "budget_exceeded",
            "monthly budget reached",
        ));
    }
    let body = serde_json::to_vec(&prepared.body).map_err(|_| {
        Reject::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "cannot encode request",
        )
    })?;
    let upstream_started = Instant::now();
    let resp = st.upstream.send(body).await.map_err(|e| {
        inc(&st.metrics.upstream_errors);
        tracing::warn!(error = %e.without_url(), "upstream request failed");
        Reject::new(
            StatusCode::BAD_GATEWAY,
            "upstream_error",
            "the upstream API is unreachable",
        )
    })?;
    let status = StatusCode::from_u16(resp.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
    let content_type = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("application/json")
        .to_string();
    if prepared.stream {
        st.padding.record(
            tenant,
            &prepared.model,
            true,
            started.elapsed().as_secs_f64() * 1000.0,
        );
        return Ok(crate::sse::stream_miss(
            st.clone(),
            tenant.to_string(),
            prepared,
            keyed,
            resp,
            status,
            &content_type,
            started,
        ));
    }
    let bytes = resp.bytes().await.map_err(|_| {
        inc(&st.metrics.upstream_errors);
        Reject::new(
            StatusCode::BAD_GATEWAY,
            "upstream_error",
            "the upstream response was interrupted",
        )
    })?;
    let upstream_ms = upstream_started.elapsed().as_secs_f64() * 1000.0;
    if status != StatusCode::OK {
        inc(&st.metrics.upstream_errors);
        return Ok((status, [("content-type", content_type)], bytes).into_response());
    }
    let Ok(mut v) = serde_json::from_slice::<Value>(&bytes) else {
        return Ok((status, [("content-type", content_type)], bytes).into_response());
    };
    st.charge(
        tenant,
        cost_micro_eur(v.get("usage"), st.config.price(&prepared.model)),
    );
    if let Some(keyed) = keyed {
        if storable(&v) {
            store_answer(st, &keyed, &bytes);
        }
        crate::shadow::label_miss(st, &keyed, &answer_text(&v));
    }
    unmask_completion(&mut v, &prepared.masked);
    let total_ms = started.elapsed().as_secs_f64() * 1000.0;
    st.metrics
        .miss_overhead
        .push((total_ms - upstream_ms).max(0.0));
    st.padding.record(tenant, &prepared.model, false, total_ms);
    Ok((
        StatusCode::OK,
        [("content-type", "application/json")],
        v.to_string(),
    )
        .into_response())
}

/// Encrypt and store an answer, and index it.
pub fn store_answer(st: &Arc<AppState>, keyed: &Keyed, payload: &[u8]) {
    let now = now_secs();
    let meta = EntryMeta {
        id: random_u64(),
        tenant: keyed.tenant.clone(),
        namespace: keyed.scope.namespace(),
        template: keyed.template.text.clone(),
        slots: keyed.template.slots.key(),
        created: now,
        expires: now + keyed.ttl,
        shared: false,
    };
    if let Err(e) = lock!(st.store).put_entry(&meta, &keyed.vector, payload) {
        tracing::warn!(error = %e, "cannot store entry");
        return;
    }
    write!(st.engine).insert(meta, &keyed.vector);
    st.observe_idf(&keyed.template.text);
    inc(&st.metrics.stored);
    if st.config.sharing.enabled {
        promote(st, keyed, payload);
    }
}

/// Count this miss towards k-tenant promotion and publish a shared copy on the k-th tenant.
fn promote(st: &Arc<AppState>, keyed: &Keyed, payload: &[u8]) {
    let slots = keyed.template.slots.key();
    let key = PromotionKey {
        template: &keyed.template.text,
        slots: &slots,
        model: &keyed.model,
        system_prompt_sha256: &keyed.scope.system_prompt_sha256,
    };
    let (visibility, _) = {
        let mut store = lock!(st.store);
        st.promotion
            .observe(&mut *store, &keyed.tenant, &key, keyed.personal_data)
    };
    // Earlier turns are private context: only first-turn questions are shared.
    let first_turn = keyed.scope.context_sha256 == mnemosyne_core::template::sha256_hex("");
    if visibility != Visibility::Shared || !first_turn {
        return;
    }
    let shared_ns = keyed.scope.shared().namespace();
    if read!(st.engine)
        .find_exact(shared_ns, &keyed.template.text, &slots)
        .is_some()
    {
        return;
    }
    let now = now_secs();
    let meta = EntryMeta {
        id: random_u64(),
        tenant: crate::store::SYSTEM_TENANT.to_string(),
        namespace: shared_ns,
        template: keyed.template.text.clone(),
        slots,
        created: now,
        expires: now + keyed.ttl,
        shared: true,
    };
    if let Err(e) = lock!(st.store).put_entry(&meta, &keyed.vector, payload) {
        tracing::warn!(error = %e, "cannot store shared entry");
        return;
    }
    write!(st.engine).insert(meta, &keyed.vector);
    inc(&st.metrics.promotions);
}

fn stats_allowed(st: &AppState, headers: &HeaderMap) -> bool {
    !st.config.server.protect_stats || st.admin_ok(headers)
}

async fn metrics(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if !stats_allowed(&st, &headers) {
        return error_response(&Reject::new(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "admin token required",
        ));
    }
    let (n, shared) = {
        let e = read!(st.engine);
        (e.len(), e.shared_count())
    };
    (
        StatusCode::OK,
        [("content-type", "text/plain; version=0.0.4")],
        st.metrics.prometheus(n, shared),
    )
        .into_response()
}

async fn stats(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if !stats_allowed(&st, &headers) {
        return error_response(&Reject::new(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "admin token required",
        ));
    }
    let (n, shared, tau, version) = {
        let e = read!(st.engine);
        (
            e.len(),
            e.shared_count(),
            e.calibration.global_tau,
            e.calibration.version,
        )
    };
    (
        StatusCode::OK,
        [("content-type", "application/json")],
        st.metrics.stats(n, shared, tau, version).to_string(),
    )
        .into_response()
}

fn admin_denied(st: &AppState, headers: &HeaderMap) -> Option<Response> {
    if st.secrets.admin_token.is_none() {
        return Some(error_response(&Reject::new(
            StatusCode::FORBIDDEN,
            "admin_disabled",
            "no admin token configured",
        )));
    }
    if !st.admin_ok(headers) {
        return Some(error_response(&Reject::new(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "admin token required",
        )));
    }
    None
}

async fn admin_flush(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    if let Some(r) = admin_denied(&st, &headers) {
        return r;
    }
    let Some(tenant) = q
        .get("tenant")
        .filter(|t| st.config.tenants.contains_key(t.as_str()))
    else {
        return error_response(&Reject::new(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            "unknown or missing tenant",
        ));
    };
    let removed = write!(st.engine).remove_tenant(tenant).len();
    let _ = lock!(st.store).flush_tenant(tenant);
    Json(json!({ "tenant": tenant, "removed": removed })).into_response()
}

async fn admin_recalibrate(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if let Some(r) = admin_denied(&st, &headers) {
        return r;
    }
    match crate::shadow::recalibrate(&st) {
        Ok(cal) => Json(json!({
            "version": cal.version, "global_tau": cal.global_tau, "regions": cal.taus.len(),
            "negatives": cal.n_neg, "positives": cal.n_pos,
        }))
        .into_response(),
        Err(e) => error_response(&Reject::new(
            StatusCode::CONFLICT,
            "not_enough_labels",
            e.to_string(),
        )),
    }
}

use axum::Json;

#[derive(serde::Deserialize)]
struct FalseHitReport {
    tenant: String,
    /// Entry id from the `X-Mnemosyne-Entry` header of the wrong answer.
    entry: String,
    /// The prompt that received the wrong answer.
    prompt: String,
}

/// Report a false hit by hand: the entry is dropped and, with `moonshot`, an antibody forms.
async fn admin_false_hit(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Some(r) = admin_denied(&st, &headers) {
        return r;
    }
    let bad = |m: &str| {
        error_response(&Reject::new(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            m,
        ))
    };
    let Ok(report) = serde_json::from_slice::<FalseHitReport>(&body) else {
        return bad("expected {\"tenant\", \"entry\", \"prompt\"}");
    };
    let Ok(id) = u64::from_str_radix(report.entry.trim(), 16) else {
        return bad("entry must be hex");
    };
    let Some((owner, cached)) = read!(st.engine)
        .entry(id)
        .map(|e| (e.tenant.clone(), e.template.clone()))
    else {
        return bad("no such entry for this tenant");
    };
    if owner != report.tenant {
        return bad("no such entry for this tenant");
    }
    let query = analyze(&mnemosyne_core::pii::mask(&report.prompt).text).text;
    crate::shadow::confirmed_false_hit(&st, &report.tenant, id, &query);
    inc(&st.metrics.false_hits);
    let antibody = lock!(st.immune)
        .blocks(&report.tenant, &query, &cached)
        .map(|c| format!("LEARNED_{c}"));
    Json(json!({ "removed": id_hex(id), "antibody": antibody })).into_response()
}

fn id_hex(id: u64) -> String {
    format!("{id:016x}")
}

/// Response with a streaming body.
pub fn streaming_response(status: StatusCode, content_type: &str, body: Body) -> Response {
    let mut r = Response::new(body);
    *r.status_mut() = status;
    if let Ok(v) = HeaderValue::from_str(content_type) {
        r.headers_mut().insert("content-type", v);
    }
    r.headers_mut()
        .insert("cache-control", HeaderValue::from_static("no-cache"));
    r
}

/// Apply a header to a response (for other modules).
pub fn set_header(resp: &mut Response, name: &'static str, value: &str) {
    header(resp, name, value);
}
