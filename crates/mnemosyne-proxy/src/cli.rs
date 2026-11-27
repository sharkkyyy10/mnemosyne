//! Command-line interface.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use mnemosyne_core::conformal::{recalibrate, EmbeddedPair};
use mnemosyne_core::embed::{Embedder, HashEmbedder};
use mnemosyne_core::injection;
use mnemosyne_core::pii;
use mnemosyne_core::template::analyze;
use mnemosyne_core::ttl::TtlRules;
use serde::Deserialize;
use serde_json::json;

use crate::config::{Config, Secrets};
use crate::server::{router, AppState};

/// Mnemosyne: a semantic cache and firewall for chat-completion APIs.
#[derive(Parser, Debug)]
#[command(name = "mnemosyne", version, about)]
pub struct Cli {
    /// Command.
    #[command(subcommand)]
    pub command: Command,
}

/// Commands.
#[derive(Subcommand, Debug)]
pub enum Command {
    /// Run the proxy.
    Serve {
        /// Configuration file.
        #[arg(long, default_value = "mnemosyne.toml")]
        config: PathBuf,
    },
    /// Show the template, slots, TTL class and firewall findings of a prompt.
    Inspect {
        /// The prompt.
        prompt: String,
    },
    /// Offline calibration from labelled pairs (JSON lines).
    Calibrate {
        /// Pairs file: one `{"a": "...", "b": "...", "same": true}` per line.
        #[arg(long)]
        pairs: PathBuf,
        /// Target false-hit probability.
        #[arg(long, default_value_t = 0.01)]
        alpha: f64,
        /// Similarity floor.
        #[arg(long, default_value_t = 0.80)]
        tau_floor: f32,
        /// Output file (stdout when absent).
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Run the deterministic benchmark and write its result files.
    Bench {
        /// Benchmark results.
        #[arg(long, default_value = "site/public/demo/bench.json")]
        out: PathBuf,
        /// Constellation (2D projection of templates).
        #[arg(long, default_value = "site/public/demo/constellation.json")]
        constellation: PathBuf,
        /// Playground corpus and calibration.
        #[arg(long, default_value = "site/public/demo/corpus.json")]
        corpus: PathBuf,
        /// Measured latency (not deterministic, so kept apart).
        #[arg(long, default_value = "site/public/demo/latency.json")]
        latency: PathBuf,
        /// Small sizes, for a fast check.
        #[arg(long)]
        quick: bool,
    },
}

/// Run the CLI.
pub async fn run(cli: Cli) -> Result<()> {
    match cli.command {
        Command::Serve { config } => serve(&config).await,
        Command::Bench {
            out,
            constellation,
            corpus,
            latency,
            quick,
        } => {
            crate::bench::run_to_files(&out, &constellation, Some(&corpus), Some(&latency), quick)?;
            eprintln!(
                "wrote {}, {}, {} and {}",
                out.display(),
                constellation.display(),
                corpus.display(),
                latency.display()
            );
            Ok(())
        }
        Command::Inspect { prompt } => {
            println!("{}", serde_json::to_string_pretty(&inspect(&prompt))?);
            Ok(())
        }
        Command::Calibrate {
            pairs,
            alpha,
            tau_floor,
            out,
        } => {
            let text = std::fs::read_to_string(&pairs)
                .with_context(|| format!("cannot read {}", pairs.display()))?;
            let cal = calibrate_text(&text, alpha, tau_floor)?;
            let json = serde_json::to_string_pretty(&cal)?;
            match out {
                Some(p) => std::fs::write(&p, json)
                    .with_context(|| format!("cannot write {}", p.display()))?,
                None => println!("{json}"),
            }
            eprintln!(
                "calibrated: {} negatives, {} positives, {} regions, global tau {:.4}",
                cal.n_neg,
                cal.n_pos,
                cal.taus.len(),
                cal.global_tau
            );
            Ok(())
        }
    }
}

/// The `inspect` report.
pub fn inspect(prompt: &str) -> serde_json::Value {
    let t = analyze(prompt);
    let findings = pii::detect(prompt);
    let masked = pii::mask(prompt);
    let inj = injection::score(prompt);
    json!({
        "template": t.text,
        "slots": t.slots.items.iter().map(|s| json!({
            "kind": s.kind, "canonical": s.canonical,
            "text": if s.kind.is_hashed() { "[hashed]".to_string() } else { t.normalized.text[s.span.0..s.span.1].to_string() },
        })).collect::<Vec<_>>(),
        "ttl": TtlRules::default().classify(prompt).label(),
        "pii": { "findings": findings.iter().map(|f| f.kind.label()).collect::<Vec<_>>(), "masked": masked.text },
        "injection": { "score": inj.score, "matched": inj.matched },
    })
}

#[derive(Deserialize)]
struct PairLine {
    a: String,
    b: String,
    same: bool,
}

/// Calibrate from JSON-lines text. Pairs with different slots are skipped: they can never hit.
pub fn calibrate_text(
    text: &str,
    alpha: f64,
    tau_floor: f32,
) -> Result<mnemosyne_core::conformal::Calibration> {
    let lines: Vec<PairLine> = text
        .lines()
        .filter(|l| !l.trim().is_empty())
        .enumerate()
        .map(|(i, l)| {
            serde_json::from_str(l).with_context(|| format!("line {}: invalid pair", i + 1))
        })
        .collect::<Result<_>>()?;
    let mut emb = HashEmbedder::default();
    for p in &lines {
        emb.observe(&analyze(&p.a).text);
        emb.observe(&analyze(&p.b).text);
    }
    let pairs: Vec<EmbeddedPair> = lines
        .iter()
        .filter_map(|p| {
            let (a, b) = (analyze(&p.a), analyze(&p.b));
            if a.slots.key() != b.slots.key() {
                return None;
            }
            let (va, vb) = (emb.embed(&a.text), emb.embed(&b.text));
            Some(EmbeddedPair {
                sim: mnemosyne_core::embed::dot(&va, &vb),
                same_answer: p.same,
                embedding: va,
            })
        })
        .collect();
    Ok(recalibrate(&pairs, alpha, tau_floor, 1))
}

async fn serve(path: &std::path::Path) -> Result<()> {
    let config = Config::load(path)?;
    let secrets = Secrets::from_env(&config)?;
    let listen = config.server.listen.clone();
    let state = AppState::new(config, secrets)?;
    spawn_maintenance(state.clone());
    let listener = tokio::net::TcpListener::bind(&listen)
        .await
        .with_context(|| format!("cannot listen on {listen}"))?;
    tracing::info!(%listen, entries = crate::server::read!(state.engine).len(), "mnemosyne listening");
    let shutdown_state = state.clone();
    axum::serve(listener, router(state))
        .with_graceful_shutdown(async move {
            let _ = tokio::signal::ctrl_c().await;
            shutdown_state.save_idf();
        })
        .await?;
    Ok(())
}

/// Purge expired entries every 10 minutes.
pub fn spawn_maintenance(state: Arc<AppState>) {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(600));
        loop {
            tick.tick().await;
            let n = state.purge();
            if n > 0 {
                tracing::info!(removed = n, "purged expired entries");
            }
            state.save_idf();
            crate::immune_hook::decay(&state);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inspect_reports_slots_and_hides_personal_values() {
        let r = inspect("Refund policy for France? Mail jane@example.org");
        assert_eq!(r["template"], "refund policy for {COUNTRY}? mail {EMAIL}");
        let text = r.to_string();
        assert!(text.contains("\"FR\""));
        assert!(!r["slots"].to_string().contains("jane"));
        assert_eq!(
            r["pii"]["masked"],
            "Refund policy for France? Mail [EMAIL_1]"
        );
    }

    #[test]
    fn calibrate_from_lines() {
        let mut text = String::new();
        for i in 0..150 {
            text.push_str(&format!("{{\"a\":\"What is the refund policy {i} for France?\",\"b\":\"Tell me the warranty {i} in France\",\"same\":false}}\n"));
        }
        let cal = calibrate_text(&text, 0.05, 0.8).unwrap();
        assert!(cal.n_neg > 0);
        assert!(calibrate_text("not json", 0.05, 0.8).is_err());
    }
}
