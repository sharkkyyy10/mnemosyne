//! Mnemosyne core: pure, synchronous and WebAssembly-compatible cache logic.

/// Crate version, shared by the proxy and the WebAssembly bindings.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[cfg(test)]
mod tests {
    #[test]
    fn version_is_set() {
        assert!(!super::VERSION.is_empty());
    }
}
