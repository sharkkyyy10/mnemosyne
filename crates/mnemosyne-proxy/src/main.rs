//! `mnemosyne` command-line entry point.

use clap::Parser;
use mnemosyne_proxy::cli::{run, Cli};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "mnemosyne=info,mnemosyne_proxy=info".into()),
        )
        .with_writer(std::io::stderr)
        .init();
    run(Cli::parse()).await
}
