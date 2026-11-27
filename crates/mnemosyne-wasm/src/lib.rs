//! WebAssembly bindings for the site playground.

use wasm_bindgen::prelude::*;

/// Version of the core compiled into this module.
#[wasm_bindgen]
pub fn version() -> String {
    mnemosyne_core::VERSION.to_string()
}
