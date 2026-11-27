#!/usr/bin/env bash
# Build a wasm-bindgen crate into site/public/wasm with a CLI that exactly
# matches the wasm-bindgen version in Cargo.lock (the usual source of breakage).
#
# Usage: scripts/wasm.sh <crate-name> <out-name>
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
CRATE="${1:?crate name}"
OUT_NAME="${2:?output name}"
OUT_DIR="$ROOT/site/public/wasm"

die() { printf '\033[1;31m✖\033[0m %s\n' "$*" >&2; exit 1; }
log() { printf '\033[1;36m▸\033[0m %s\n' "$*"; }

cd "$ROOT"
rustup target list --installed | grep -qx wasm32-unknown-unknown || rustup target add wasm32-unknown-unknown
[[ -f Cargo.lock ]] || cargo generate-lockfile
WANT="$(awk '/^name = "wasm-bindgen"$/{getline; gsub(/version = |"/,""); print; exit}' Cargo.lock)"
[[ -n "$WANT" ]] || die "wasm-bindgen not found in Cargo.lock"
HAVE="$(wasm-bindgen --version 2>/dev/null | awk '{print $2}' || true)"
if [[ "$HAVE" != "$WANT" ]]; then
  log "installing wasm-bindgen-cli $WANT (had: ${HAVE:-none})"
  cargo install wasm-bindgen-cli --version "$WANT" --locked
fi

log "building $CRATE for wasm32"
cargo build -p "$CRATE" --target wasm32-unknown-unknown --release
LIB="$(echo "$CRATE" | tr '-' '_')"
WASM="$ROOT/target/wasm32-unknown-unknown/release/$LIB.wasm"
[[ -f "$WASM" ]] || die "expected $WASM (is crate-type = [\"cdylib\", \"rlib\"] set?)"
mkdir -p "$OUT_DIR"
wasm-bindgen --target web --no-typescript --out-dir "$OUT_DIR" --out-name "$OUT_NAME" "$WASM"
log "wrote site/public/wasm/${OUT_NAME}.js and ${OUT_NAME}_bg.wasm ($(wc -c < "$OUT_DIR/${OUT_NAME}_bg.wasm") bytes)"
