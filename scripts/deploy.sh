#!/usr/bin/env bash
# Deploy the built site to Cloudflare Workers Static Assets using curl only.
# Project settings come from ./project.config (committed, no secrets).
#
# Usage:  scripts/deploy.sh [--dry-run]
# Env:    CLOUDFLARE_API_TOKEN   (Account > Workers Scripts > Edit; plus D1 > Edit if D1_NAME is set)
#         CLOUDFLARE_ACCOUNT_ID
#         CF_COMPAT_DATE         (default: 2026-11-01)
#         CF_API_BASE            (default: https://api.cloudflare.com/client/v4; override for tests)
#         CF_SMOKE_URL           (optional; skip the workers.dev lookup and smoke-test this URL)
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
DRY_RUN=0
for arg in "$@"; do
  case "$arg" in
    --dry-run) DRY_RUN=1 ;;
    *) printf 'unknown argument: %s\n' "$arg" >&2; exit 2 ;;
  esac
done

log() { printf '\033[1;36m▸\033[0m %s\n' "$*"; }
die() { printf '\033[1;31m✖\033[0m %s\n' "$*" >&2; exit 1; }

[[ -f "$ROOT/project.config" ]] || die "project.config missing"
# shellcheck source=/dev/null
. "$ROOT/project.config"
: "${PROJECT_NAME:?PROJECT_NAME missing in project.config}"
: "${DISPLAY_NAME:?DISPLAY_NAME missing in project.config}"
ASSET_DIR="$ROOT/${ASSET_DIR:-site/dist}"
SMOKE_PATHS="${SMOKE_PATHS:-}"
D1_NAME="${D1_NAME:-}"

HELPER="$ROOT/scripts/cf-assets.mjs"
WORKER_FILE="$ROOT/worker/index.js"
SCHEMA_FILE="$ROOT/worker/schema.sql"
API="${CF_API_BASE:-https://api.cloudflare.com/client/v4}"
COMPAT="${CF_COMPAT_DATE:-2026-11-01}"

for bin in curl node; do command -v "$bin" >/dev/null || die "$bin is required"; done
[[ -d "$ASSET_DIR" ]] || die "asset dir '$ASSET_DIR' not found (build the site first)"
[[ -f "$WORKER_FILE" ]] || die "worker/index.js missing"
if [[ -n "$D1_NAME" ]]; then [[ -f "$SCHEMA_FILE" ]] || die "D1_NAME is set but worker/schema.sql is missing"; fi

WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

COUNT="$(node "$HELPER" manifest "$ASSET_DIR" "$WORK")"
log "manifest: $COUNT files from ${ASSET_DIR#"$ROOT"/}"
grep -q "<title>$DISPLAY_NAME" "$ASSET_DIR/index.html" || die "index.html <title> must start with '$DISPLAY_NAME'"

if [[ "$DRY_RUN" == 1 ]]; then
  node "$HELPER" metadata "dry-run" "$COMPAT" "$WORK/metadata.json" ${D1_NAME:+00000000-0000-0000-0000-000000000000}
  if [[ -n "$D1_NAME" ]]; then
    n="$(node "$HELPER" schema "$SCHEMA_FILE" "$WORK/sql")"
    log "schema: $n statements"
  fi
  log "dry run OK for '$PROJECT_NAME' (nothing uploaded)"
  exit 0
fi

: "${CLOUDFLARE_API_TOKEN:?CLOUDFLARE_API_TOKEN is not set}"
: "${CLOUDFLARE_ACCOUNT_ID:?CLOUDFLARE_ACCOUNT_ID is not set}"
ACC="$API/accounts/$CLOUDFLARE_ACCOUNT_ID"
AUTH=(-H "Authorization: Bearer $CLOUDFLARE_API_TOKEN")

# cf <out-file> <expected-codes-regex> <curl args...>
cf() {
  local out="$1" expect="$2"; shift 2
  local code
  code="$(curl -sS --retry 3 --retry-delay 2 -o "$out" -w '%{http_code}' "$@")" || die "network error calling Cloudflare"
  [[ "$code" =~ ^($expect)$ ]] || { node "$HELPER" check "$out" "HTTP $code" 2>&1 >&2 || true; die "unexpected HTTP $code"; }
}

log "verifying API token"
cf "$WORK/verify.json" "200|401|403" "${AUTH[@]}" "$API/user/tokens/verify"
if ! node "$HELPER" check "$WORK/verify.json" "token verify" 2>/dev/null; then
  cf "$WORK/verify.json" "200" "${AUTH[@]}" "$ACC/tokens/verify"
  node "$HELPER" check "$WORK/verify.json" "token verify"
fi

D1_UUID=""
if [[ -n "$D1_NAME" ]]; then
  log "ensuring D1 database '$D1_NAME'"
  cf "$WORK/d1list.json" "200" "${AUTH[@]}" "$ACC/d1/database?name=$D1_NAME&per_page=100"
  node "$HELPER" check "$WORK/d1list.json" "list D1"
  if ! D1_UUID="$(node "$HELPER" find-d1 "$WORK/d1list.json" "$D1_NAME")"; then
    cf "$WORK/d1new.json" "200|201" "${AUTH[@]}" -H "Content-Type: application/json" -X POST \
      --data "{\"name\":\"$D1_NAME\"}" "$ACC/d1/database"
    node "$HELPER" check "$WORK/d1new.json" "create D1"
    D1_UUID="$(node "$HELPER" get "$WORK/d1new.json" result.uuid)" || die "D1 create returned no uuid"
    log "created D1 $D1_UUID"
  fi
  n="$(node "$HELPER" schema "$SCHEMA_FILE" "$WORK/sql")"
  log "applying schema ($n statements, idempotent)"
  for ((k = 0; k < n; k++)); do
    cf "$WORK/q.json" "200" "${AUTH[@]}" -H "Content-Type: application/json" -X POST \
      --data-binary "@$WORK/sql/stmt-$k.json" "$ACC/d1/database/$D1_UUID/query"
    node "$HELPER" check "$WORK/q.json" "schema statement $k"
  done
fi

log "opening asset upload session"
cf "$WORK/session.json" "200|201" "${AUTH[@]}" -H "Content-Type: application/json" \
  -X POST --data-binary "@$WORK/manifest-body.json" \
  "$ACC/workers/scripts/$PROJECT_NAME/assets-upload-session"
node "$HELPER" check "$WORK/session.json" "upload session"
UPLOAD_JWT="$(node "$HELPER" get "$WORK/session.json" result.jwt)" || die "no upload token returned"
COMPLETION_JWT="$UPLOAD_JWT"

node "$HELPER" buckets "$WORK/session.json" "$WORK" > "$WORK/buckets.txt"
BUCKETS="$(wc -l < "$WORK/buckets.txt" | tr -d ' ')"
if [[ "$BUCKETS" == 0 ]]; then
  log "all assets already uploaded"
else
  i=0
  while read -r line; do
    i=$((i + 1))
    form=()
    for pair in $line; do
      hash="${pair%%|*}"; mime="${pair#*|}"
      form+=(-F "$hash=<$WORK/b64/$hash.b64;type=$mime")
    done
    log "uploading bucket $i/$BUCKETS ($(( ${#form[@]} / 2 )) files)"
    cf "$WORK/upload.json" "200|201|202" -H "Authorization: Bearer $UPLOAD_JWT" -X POST "${form[@]}" \
      "$ACC/workers/assets/upload?base64=true"
    node "$HELPER" check "$WORK/upload.json" "asset upload"
    if jwt="$(node "$HELPER" get "$WORK/upload.json" result.jwt)"; then COMPLETION_JWT="$jwt"; fi
  done < "$WORK/buckets.txt"
  [[ "$COMPLETION_JWT" != "$UPLOAD_JWT" ]] || die "upload finished without a completion token"
fi

log "deploying worker '$PROJECT_NAME'"
node "$HELPER" metadata "$COMPLETION_JWT" "$COMPAT" "$WORK/metadata.json" ${D1_UUID:+"$D1_UUID"}
cf "$WORK/script.json" "200|201" "${AUTH[@]}" -X PUT \
  -F "metadata=@$WORK/metadata.json;type=application/json" \
  -F "worker.js=@$WORKER_FILE;filename=worker.js;type=application/javascript+module" \
  "$ACC/workers/scripts/$PROJECT_NAME"
node "$HELPER" check "$WORK/script.json" "script deploy"

if [[ -n "${CF_SMOKE_URL:-}" ]]; then
  URL="${CF_SMOKE_URL%/}"
else
  log "enabling workers.dev route"
  cf "$WORK/sub.json" "200|201" "${AUTH[@]}" -H "Content-Type: application/json" -X POST \
    --data '{"enabled":true,"previews_enabled":false}' "$ACC/workers/scripts/$PROJECT_NAME/subdomain"
  node "$HELPER" check "$WORK/sub.json" "enable workers.dev"
  cf "$WORK/acct-sub.json" "200|404" "${AUTH[@]}" "$ACC/workers/subdomain"
  SUB="$(node "$HELPER" get "$WORK/acct-sub.json" result.subdomain)" \
    || die "no workers.dev subdomain on this account: open Workers & Pages in the dashboard once to claim one, then rerun"
  URL="https://$PROJECT_NAME.$SUB.workers.dev"
fi

log "smoke testing $URL"
ok=0
for _ in $(seq 1 15); do
  if curl -fsS "$URL/" -o "$WORK/home.html" && grep -q "<title>$DISPLAY_NAME" "$WORK/home.html"; then ok=1; break; fi
  sleep 3
done
[[ "$ok" == 1 ]] || die "home page did not come up at $URL"
curl -fsS "$URL/healthz" | grep -qx "ok" || die "/healthz failed"
curl -fsS -H "Sec-Fetch-Mode: navigate" -H "Accept: text/html" "$URL/__spa/route/check" -o "$WORK/spa.html" \
  && grep -q "<title>$DISPLAY_NAME" "$WORK/spa.html" || die "SPA route fallback failed"
for p in $SMOKE_PATHS; do
  size="$(curl -fsS -o /dev/null -w '%{size_download}' "$URL$p")" || die "smoke path $p failed"
  [[ "$size" -gt 0 ]] || die "smoke path $p is empty"
  log "ok $p ($size bytes)"
done
if [[ -n "$D1_NAME" ]]; then
  curl -fsS "$URL/api/health" | grep -q '"db":"ok"' || die "/api/health did not report db ok"
  log "ok /api/health (database reachable)"
fi

log "live: $URL"
