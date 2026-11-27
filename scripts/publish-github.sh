#!/usr/bin/env bash
# Create (if needed) github.com/$GH_OWNER/$PROJECT_NAME and push the current branch.
# Project settings come from ./project.config.
# Usage:  scripts/publish-github.sh
# Env:    GITHUB_TOKEN   (classic: public_repo scope; or taken from `gh auth token`)
#         GH_OWNER       (default: sharkkyyy10)
#         GH_PRIVATE     (default: false)
#         GH_API_BASE    (default: https://api.github.com; override for tests)
#         GIT_REMOTE_URL (default: https://github.com/$GH_OWNER/$PROJECT_NAME.git; override for tests)
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
log() { printf '\033[1;36m▸\033[0m %s\n' "$*"; }
die() { printf '\033[1;31m✖\033[0m %s\n' "$*" >&2; exit 1; }

[[ -f "$ROOT/project.config" ]] || die "project.config missing"
# shellcheck source=/dev/null
. "$ROOT/project.config"
: "${PROJECT_NAME:?PROJECT_NAME missing in project.config}"
DESCRIPTION="${DESCRIPTION:-}"

OWNER="${GH_OWNER:-sharkkyyy10}"
REPO="$PROJECT_NAME"
PRIVATE="${GH_PRIVATE:-false}"
API="${GH_API_BASE:-https://api.github.com}"
REMOTE="${GIT_REMOTE_URL:-https://github.com/$OWNER/$REPO.git}"
HELPER="$ROOT/scripts/cf-assets.mjs"

if [[ -z "${GITHUB_TOKEN:-}" ]] && command -v gh >/dev/null && gh auth status >/dev/null 2>&1; then
  GITHUB_TOKEN="$(gh auth token)"
fi
: "${GITHUB_TOKEN:?set GITHUB_TOKEN or log in with gh}"

cd "$ROOT"
git rev-parse HEAD >/dev/null 2>&1 || die "no commits yet"

WORK="$(mktemp -d)"; trap 'rm -rf "$WORK"' EXIT
H=(-H "Authorization: Bearer $GITHUB_TOKEN" -H "Accept: application/vnd.github+json" -H "X-GitHub-Api-Version: 2022-11-28")
gh_api() { curl -sS -o "$1" -w '%{http_code}' "${H[@]}" "${@:2}" || die "network error calling GitHub"; }

code="$(gh_api "$WORK/user.json" "$API/user")"
[[ "$code" == 200 ]] || die "token rejected by GitHub (HTTP $code)"
LOGIN="$(node "$HELPER" get "$WORK/user.json" login)" || die "no login in /user response"
lower() { printf '%s' "$1" | tr '[:upper:]' '[:lower:]'; }
# GitHub logins are case-insensitive; compare that way (portable to bash 3.2 on macOS).
[[ "$(lower "$LOGIN")" == "$(lower "$OWNER")" ]] || die "token belongs to '$LOGIN', expected '$OWNER'"

UID_="$(node "$HELPER" get "$WORK/user.json" id)" || die "no id in /user response"
EMAIL="$UID_+$OWNER@users.noreply.github.com"
git config user.name "$OWNER"
git config user.email "$EMAIL"

BAD="$(git log --format='%an <%ae>%n%cn <%ce>' | sort -u | grep -v -x "$OWNER <$EMAIL>" || true)"
if [[ -n "$BAD" ]]; then
  printf '%s\n' "$BAD" >&2
  die "history contains other identities (listed above); rewrite them before publishing"
fi
if git log --format=%B | grep -qi '^co-authored-by:'; then
  die "history contains Co-Authored-By trailers; remove them before publishing"
fi

code="$(gh_api "$WORK/repo.json" "$API/repos/$OWNER/$REPO")"
if [[ "$code" == 404 ]]; then
  log "creating $OWNER/$REPO"
  node "$HELPER" repo-body "$REPO" "$DESCRIPTION" "$PRIVATE" "$WORK/body.json"
  code="$(gh_api "$WORK/create.json" -X POST --data-binary "@$WORK/body.json" "$API/user/repos")"
  [[ "$code" == 201 ]] || die "could not create repo (HTTP $code)"
elif [[ "$code" == 200 ]]; then
  log "$OWNER/$REPO already exists"
else
  die "could not read repo (HTTP $code)"
fi

if git remote get-url origin >/dev/null 2>&1; then git remote set-url origin "$REMOTE"; else git remote add origin "$REMOTE"; fi

BRANCH="$(git symbolic-ref --short HEAD)"
log "pushing $BRANCH"
BASIC="$(printf 'x-access-token:%s' "$GITHUB_TOKEN" | base64 | tr -d '\n')"
git -c "http.https://github.com/.extraheader=AUTHORIZATION: basic $BASIC" push -u origin "$BRANCH"

log "done: https://github.com/$OWNER/$REPO"
