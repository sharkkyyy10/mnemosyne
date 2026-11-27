//! The internal HTTP embedding service client.
//!
//! `POST {url}` with `{"inputs": [text]}`, expecting `[[f32, ...]]`. When the service is
//! unavailable the proxy falls back to the hash embedder; the two kinds of vectors live in
//! different namespaces, so they are never compared with each other.

use std::time::Duration;

use anyhow::{anyhow, Context, Result};
use mnemosyne_core::embed::normalize;
use serde_json::json;

/// HTTP embedder.
#[derive(Clone)]
pub struct HttpEmbedder {
    client: reqwest::Client,
    url: String,
    dim: usize,
}

impl HttpEmbedder {
    /// New client.
    pub fn new(url: &str, timeout_ms: u64, dim: usize) -> Result<Self> {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_millis(timeout_ms))
            .build()
            .context("cannot build embedder client")?;
        Ok(HttpEmbedder {
            client,
            url: url.to_string(),
            dim,
        })
    }

    /// Embed one text.
    pub async fn embed(&self, text: &str) -> Result<Vec<f32>> {
        let resp = self
            .client
            .post(&self.url)
            .json(&json!({ "inputs": [text] }))
            .send()
            .await?;
        if !resp.status().is_success() {
            return Err(anyhow!("embedder returned HTTP {}", resp.status()));
        }
        let mut batch: Vec<Vec<f32>> = resp
            .json()
            .await
            .context("embedder returned invalid JSON")?;
        let mut v = batch
            .pop()
            .ok_or_else(|| anyhow!("embedder returned no vector"))?;
        if v.len() != self.dim {
            return Err(anyhow!(
                "embedder returned {} dimensions, expected {}",
                v.len(),
                self.dim
            ));
        }
        normalize(&mut v);
        Ok(v)
    }
}
