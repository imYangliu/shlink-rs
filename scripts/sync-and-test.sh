#!/usr/bin/env bash
# Sync local code to a remote dev machine via rsync and run tests there.
# Usage:
#   REMOTE_HOST=my-campus-box REMOTE_DIR=~/shlink-rs ./scripts/sync-and-test.sh
set -euo pipefail

REMOTE_HOST="${REMOTE_HOST:-}"
REMOTE_DIR="${REMOTE_DIR:-~/shlink-rs}"

if [[ -z "$REMOTE_HOST" ]]; then
  echo "Usage: REMOTE_HOST=<ssh-host-alias> [REMOTE_DIR=~/shlink-rs] $0" >&2
  exit 1
fi

if [[ ! "$REMOTE_DIR" =~ ^[a-zA-Z0-9_./~-]+$ || "$REMOTE_HOST" == -* ]]; then
  echo "Invalid remote directory or host" >&2
  exit 1
fi

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT_DIR="$(cd "${SCRIPT_DIR}/.." && pwd)"

echo "==> Syncing ${ROOT_DIR} -> ${REMOTE_HOST}:${REMOTE_DIR}..."
# Allow only build/test inputs. Preserve remote state, including untracked configuration.
rsync -az --safe-links \
  --exclude '.env*' --exclude '.npmrc' --exclude '*.pem' --exclude '*.key' \
  --exclude '*.sqlite*' --exclude '*.db*' --exclude '*.log' --exclude 'secrets*' \
  --exclude 'node_modules/' --exclude 'target/' --exclude '*.tsbuildinfo' \
  --include '/Cargo.toml' --include '/Cargo.lock' --include '/rustfmt.toml' \
  --include '/docker-compose.test.yml' --include '/scripts/' --include '/scripts/*.sh' \
  --include '/crates/***' --include '/web/' --include '/web/dist/***' --exclude '*' \
  "${ROOT_DIR}/" "${REMOTE_HOST}:${REMOTE_DIR}/"

echo "==> Running build & test suite on ${REMOTE_HOST}..."
ssh "$REMOTE_HOST" "bash -lc 'cd ${REMOTE_DIR} && bash ./scripts/bootstrap-remote.sh && SHLINK_TEST_DB_HOST=127.0.0.1 SHLINK_E2E_ALL_DBS=1 SHLINK_E2E_INTEGRATIONS=1 INTEGRATIONS_HOST=127.0.0.1 cargo test --workspace'"
