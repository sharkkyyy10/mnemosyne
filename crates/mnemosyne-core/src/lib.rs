//! Mnemosyne core: pure, synchronous and WebAssembly-compatible cache logic.
//!
//! - [`slots`] and [`template`] split a prompt into meaning and exact facts.
//! - [`embed`] and [`index`] find similar templates.
//! - [`conformal`] turns labelled pairs into thresholds with a false-hit bound.
//! - [`pii`] and [`injection`] are the firewall checks; [`ttl`] decides lifetimes.
//! - [`corpus`] is the seeded synthetic corpus used by tests and the benchmark.

pub mod cache;
pub mod conformal;
pub mod corpus;
pub mod countries;
pub mod embed;
pub mod immune;
pub mod index;
pub mod injection;
pub mod normalize;

pub mod pii;
pub mod promotion;
pub mod rng;
pub mod slots;
pub mod template;
pub mod ttl;

/// Crate version, shared by the proxy and the WebAssembly bindings.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
