//! Mnemosyne core: pure, synchronous and WebAssembly-compatible cache logic.
//!
//! - [`slots`] and [`template`] split a prompt into meaning and exact facts.
//! - [`pii`] and [`injection`] are the firewall checks.
//! - [`ttl`] decides how long an answer may be kept.

pub mod countries;
pub mod injection;
pub mod normalize;
pub mod pii;
pub mod slots;
pub mod template;
pub mod ttl;

/// Crate version, shared by the proxy and the WebAssembly bindings.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
