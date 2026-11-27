//! Configuration file (`mnemosyne.toml`) and secrets taken from the environment.

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{bail, Context, Result};
use mnemosyne_core::injection::InjectionAction;
use mnemosyne_core::pii::PiiMode;
use mnemosyne_core::ttl::{DEFAULT_STATIC, DEFAULT_VOLATILE};
use serde::Deserialize;

/// Whole configuration.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// HTTP server and storage.
    #[serde(default)]
    pub server: ServerConfig,
    /// Upstream chat-completions API.
    pub upstream: UpstreamConfig,
    /// Cache behaviour.
    #[serde(default)]
    pub cache: CacheConfig,
    /// Embedder.
    #[serde(default)]
    pub embedder: EmbedderConfig,
    /// Personal-data handling.
    #[serde(default)]
    pub pii: PiiConfig,
    /// Prompt-injection heuristics.
    #[serde(default)]
    pub injection: InjectionConfig,
    /// TTL pattern lists.
    #[serde(default)]
    pub ttl: TtlConfig,
    /// Crowd-proven sharing.
    #[serde(default)]
    pub sharing: SharingConfig,
    /// Turn on the cache immune system (learned slot classes).
    #[serde(default = "yes")]
    pub moonshot: bool,
    /// Tenants by name.
    #[serde(default)]
    pub tenants: BTreeMap<String, TenantConfig>,
    /// Prices per model.
    #[serde(default)]
    pub prices: BTreeMap<String, Price>,
}

fn yes() -> bool {
    true
}

/// Server settings.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct ServerConfig {
    /// Listen address.
    pub listen: String,
    /// SQLite database path.
    pub database: String,
    /// Environment variable holding the admin token.
    pub admin_token_env: String,
    /// Environment variable holding the 32-byte hex master key.
    pub master_key_env: String,
    /// Require the admin token for `/stats` and `/metrics` too.
    pub protect_stats: bool,
}

impl Default for ServerConfig {
    fn default() -> Self {
        ServerConfig {
            listen: "127.0.0.1:8080".into(),
            database: "mnemosyne.db".into(),
            admin_token_env: "MNEMOSYNE_ADMIN_TOKEN".into(),
            master_key_env: "MNEMOSYNE_MASTER_KEY".into(),
            protect_stats: false,
        }
    }
}

/// Upstream settings.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpstreamConfig {
    /// Base URL; `/chat/completions` is appended.
    pub base_url: String,
    /// Environment variable holding the upstream API key.
    #[serde(default = "default_key_env")]
    pub key_env: String,
    /// Request timeout.
    #[serde(default = "default_timeout")]
    pub timeout_ms: u64,
}

fn default_key_env() -> String {
    "MNEMOSYNE_UPSTREAM_KEY".into()
}

fn default_timeout() -> u64 {
    120_000
}

/// Cache settings.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct CacheConfig {
    /// Target false-hit probability.
    pub alpha: f64,
    /// Lowest allowed similarity threshold.
    pub tau_floor: f32,
    /// Threshold used until enough labels exist.
    pub initial_tau: f32,
    /// Neighbours examined.
    pub top_k: usize,
    /// Share of lookups that are verified (hits) or labelled (near misses).
    pub shadow_rate: f64,
    /// Seed for the shadow sampler (random when absent).
    pub shadow_seed: Option<u64>,
    /// Recalibrate after this many new labels.
    pub recalibrate_every: usize,
    /// Skip the cache for temperatures above 0.7.
    pub bypass_hot_temperature: bool,
    /// Temperature assumed when a request does not set one (most providers default to 1).
    pub default_temperature: f64,
    /// Embedding cache size.
    pub embedding_cache: usize,
}

impl Default for CacheConfig {
    fn default() -> Self {
        CacheConfig {
            alpha: 0.01,
            tau_floor: 0.80,
            initial_tau: 0.95,
            top_k: 8,
            shadow_rate: 0.02,
            shadow_seed: None,
            recalibrate_every: 200,
            bypass_hot_temperature: true,
            default_temperature: 1.0,
            embedding_cache: 10_000,
        }
    }
}

/// Embedder kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum EmbedderKind {
    /// Built-in hashing embedder.
    #[default]
    Hash,
    /// An internal HTTP embedding service.
    Http,
}

/// Embedder settings.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct EmbedderConfig {
    /// Which embedder.
    pub kind: EmbedderKind,
    /// URL of the HTTP embedding service (`POST {"inputs":[text]}` → `[[f32...]]`).
    pub url: String,
    /// Timeout of the HTTP embedder.
    pub timeout_ms: u64,
    /// Dimension (hash embedder; the HTTP embedder must return this many values).
    pub dim: usize,
}

impl Default for EmbedderConfig {
    fn default() -> Self {
        EmbedderConfig {
            kind: EmbedderKind::Hash,
            url: String::new(),
            timeout_ms: 2_000,
            dim: 512,
        }
    }
}

/// PII settings.
#[derive(Debug, Clone, Deserialize, Default)]
#[serde(deny_unknown_fields, default)]
pub struct PiiConfig {
    /// Mode.
    pub mode: PiiMode,
}

/// Injection settings.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct InjectionConfig {
    /// Flag or block.
    pub action: InjectionAction,
    /// Score threshold.
    pub threshold: f32,
}

impl Default for InjectionConfig {
    fn default() -> Self {
        InjectionConfig {
            action: InjectionAction::Flag,
            threshold: 1.0,
        }
    }
}

/// TTL settings.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct TtlConfig {
    /// Volatile patterns (10 minutes).
    pub volatile: Vec<String>,
    /// Static patterns (30 days).
    #[serde(rename = "static")]
    pub static_: Vec<String>,
}

impl Default for TtlConfig {
    fn default() -> Self {
        TtlConfig {
            volatile: DEFAULT_VOLATILE.iter().map(|s| s.to_string()).collect(),
            static_: DEFAULT_STATIC.iter().map(|s| s.to_string()).collect(),
        }
    }
}

/// Crowd-proven sharing settings.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct SharingConfig {
    /// Promote entries asked independently by `k` tenants.
    pub enabled: bool,
    /// Distinct tenants needed.
    pub k: usize,
    /// Delay cross-tenant hits to a sampled miss latency.
    pub pad_cross_tenant: bool,
}

impl Default for SharingConfig {
    fn default() -> Self {
        SharingConfig {
            enabled: true,
            k: 3,
            pad_cross_tenant: true,
        }
    }
}

/// One tenant.
#[derive(Debug, Clone, Deserialize, Default)]
#[serde(deny_unknown_fields, default)]
pub struct TenantConfig {
    /// Client API keys mapped to this tenant.
    pub api_keys: Vec<String>,
    /// SHA-256 (hex) of client API keys, as an alternative to plain keys.
    pub api_key_sha256: Vec<String>,
    /// Monthly budget in euros (no limit when absent).
    pub monthly_budget_eur: Option<f64>,
}

/// Price of a model in euros per million tokens (equal to micro-euros per token).
#[derive(Debug, Clone, Copy, Deserialize, Default, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Price {
    /// Input (prompt) price.
    pub input_eur_per_mtok: f64,
    /// Output (completion) price.
    pub output_eur_per_mtok: f64,
}

impl Config {
    /// Parse a configuration from TOML text.
    pub fn parse(text: &str) -> Result<Config> {
        let cfg: Config = toml::from_str(text).context("invalid configuration")?;
        cfg.validate()?;
        Ok(cfg)
    }

    /// Load and parse a configuration file.
    pub fn load(path: &Path) -> Result<Config> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("cannot read {}", path.display()))?;
        Config::parse(&text)
    }

    fn validate(&self) -> Result<()> {
        if !(0.0 < self.cache.alpha && self.cache.alpha < 1.0) {
            bail!("cache.alpha must be in (0, 1)");
        }
        if !(0.0..=1.0).contains(&self.cache.shadow_rate) {
            bail!("cache.shadow_rate must be in [0, 1]");
        }
        if self.embedder.kind == EmbedderKind::Http && self.embedder.url.is_empty() {
            bail!("embedder.url is required when embedder.kind = \"http\"");
        }
        if self.sharing.k < 2 {
            bail!("sharing.k must be at least 2");
        }
        if self.tenants.is_empty() {
            bail!("at least one [tenants.<name>] section is required");
        }
        for name in self.tenants.keys() {
            if name == "*" || name.is_empty() {
                bail!("invalid tenant name {name:?}");
            }
        }
        Ok(())
    }

    /// Price of a model (zero when unknown).
    pub fn price(&self, model: &str) -> Price {
        self.prices.get(model).copied().unwrap_or_default()
    }
}

/// Secrets resolved from the environment.
#[derive(Clone)]
pub struct Secrets {
    /// Master key for per-tenant encryption keys.
    pub master_key: [u8; 32],
    /// Upstream API key.
    pub upstream_key: Option<String>,
    /// Admin token.
    pub admin_token: Option<String>,
}

impl std::fmt::Debug for Secrets {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Secrets")
            .field("upstream_key", &self.upstream_key.as_ref().map(|_| "<set>"))
            .field("admin_token", &self.admin_token.as_ref().map(|_| "<set>"))
            .finish_non_exhaustive()
    }
}

/// Parse a 64-character hex master key.
pub fn parse_master_key(hex_key: &str) -> Result<[u8; 32]> {
    let bytes = hex::decode(hex_key.trim()).context("master key must be hex")?;
    let key: [u8; 32] = bytes
        .try_into()
        .map_err(|_| anyhow::anyhow!("master key must be 32 bytes (64 hex chars)"))?;
    Ok(key)
}

impl Secrets {
    /// Read the secrets named by the configuration from the environment.
    pub fn from_env(cfg: &Config) -> Result<Secrets> {
        let master = std::env::var(&cfg.server.master_key_env).with_context(|| {
            format!(
                "{} is not set (generate one with: openssl rand -hex 32)",
                cfg.server.master_key_env
            )
        })?;
        let non_empty = |name: &str| std::env::var(name).ok().filter(|v| !v.is_empty());
        Ok(Secrets {
            master_key: parse_master_key(&master)?,
            upstream_key: non_empty(&cfg.upstream.key_env),
            admin_token: non_empty(&cfg.server.admin_token_env),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIN: &str = r#"
[upstream]
base_url = "http://127.0.0.1:9/v1"
[tenants.acme]
api_keys = ["k1"]
"#;

    #[test]
    fn defaults_apply() {
        let c = Config::parse(MIN).unwrap();
        assert_eq!(c.cache.alpha, 0.01);
        assert_eq!(c.cache.tau_floor, 0.80);
        assert_eq!(c.cache.shadow_rate, 0.02);
        assert!(c.cache.bypass_hot_temperature);
        assert_eq!(c.pii.mode, PiiMode::Mask);
        assert_eq!(c.sharing.k, 3);
        assert!(c.moonshot);
        assert_eq!(c.price("unknown"), Price::default());
    }

    #[test]
    fn rejects_bad_values() {
        assert!(Config::parse(&MIN.replace("[tenants.acme]\napi_keys = [\"k1\"]", "")).is_err());
        assert!(Config::parse(&format!("{MIN}\n[cache]\nalpha = 2.0\n")).is_err());
        assert!(Config::parse(&format!("{MIN}\n[cache]\nunknown_key = 1\n")).is_err());
        assert!(Config::parse(&format!("{MIN}\n[embedder]\nkind = \"http\"\n")).is_err());
    }

    #[test]
    fn example_config_parses() {
        let text = include_str!("../../../examples/mnemosyne.toml");
        let c = Config::parse(text).unwrap();
        assert!(!c.tenants.is_empty());
    }

    #[test]
    fn master_key_parsing() {
        assert!(parse_master_key(&"ab".repeat(32)).is_ok());
        assert!(parse_master_key("abcd").is_err());
        assert!(parse_master_key(&"zz".repeat(32)).is_err());
    }
}
