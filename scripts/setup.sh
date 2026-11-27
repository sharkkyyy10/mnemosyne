#!/usr/bin/env bash
# Install every dependency needed by scripts/check.sh. Idempotent; used locally and in CI.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
die() { printf '\033[1;31m✖\033[0m %s\n' "$*" >&2; exit 1; }
node -e 'process.exit(Number(process.versions.node.split(".")[0]) >= 22 ? 0 : 1)' || die "Node >= 22 required"
command -v cargo >/dev/null || die "Rust (cargo) required: https://rustup.rs"
rustup component add rustfmt clippy >/dev/null
rustup target list --installed | grep -qx wasm32-unknown-unknown || rustup target add wasm32-unknown-unknown
(cd site && npm ci)
if [[ "${CI:-}" == "true" ]]; then
  (cd site && npx playwright install --with-deps chromium)
else
  (cd site && npx playwright install chromium)
fi
echo "setup complete"
