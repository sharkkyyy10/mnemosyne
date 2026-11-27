//! The upstream chat-completions client. Bodies are never logged.

use std::time::Duration;

use anyhow::{Context, Result};
use reqwest::header::{HeaderValue, AUTHORIZATION, CONTENT_TYPE};

use crate::config::UpstreamConfig;

/// Upstream client.
#[derive(Clone)]
pub struct Upstream {
    client: reqwest::Client,
    url: String,
    key: Option<String>,
}

impl Upstream {
    /// Build a client for `{base_url}/chat/completions`.
    pub fn new(cfg: &UpstreamConfig, key: Option<String>) -> Result<Self> {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_millis(cfg.timeout_ms))
            .build()
            .context("cannot build upstream client")?;
        let url = format!("{}/chat/completions", cfg.base_url.trim_end_matches('/'));
        Ok(Upstream { client, url, key })
    }

    /// POST a request body.
    pub async fn send(&self, body: Vec<u8>) -> reqwest::Result<reqwest::Response> {
        let mut req = self
            .client
            .post(&self.url)
            .header(CONTENT_TYPE, HeaderValue::from_static("application/json"))
            .body(body);
        if let Some(k) = &self.key {
            req = req.header(AUTHORIZATION, format!("Bearer {k}"));
        }
        req.send().await
    }
}
