//! Mnemosyne proxy: a semantic cache and firewall in front of chat-completion APIs.

pub mod bench;
pub mod budget;
pub mod cli;
pub mod config;
pub mod embedder;
pub mod immune_hook;
pub mod metrics;
pub mod padding;
pub mod request;
pub mod server;
pub mod shadow;
pub mod sse;
pub mod store;
pub mod upstream;
