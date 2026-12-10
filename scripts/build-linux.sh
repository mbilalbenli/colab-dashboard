#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
UI_DIR="$ROOT_DIR/ui"
TAURI_DIR="$ROOT_DIR/src-tauri"

info()  { printf "\033[1;34m[build-linux]\033[0m %s\n" "$*"; }
ok()    { printf "\033[1;32m[ok]\033[0m          %s\n" "$*"; }
fail()  { printf "\033[1;31m[error]\033[0m       %s\n" "$*" >&2; exit 1; }

if command -v bun >/dev/null 2>&1; then
  RUNNER="bunx"
  PM="bun"
elif command -v npx >/dev/null 2>&1; then
  RUNNER="npx --yes"
  PM="npm"
else
  fail "Neither bun nor npm/npx was found. Run scripts/setup.sh first."
fi

info "Building frontend (ui/dist) with $PM..."
cd "$UI_DIR"
if [[ "$PM" == "bun" ]]; then
  bun install --frozen-lockfile 2>/dev/null || bun install
  bun run build
else
  npm ci 2>/dev/null || npm install
  npm run build
fi

info "Bundling Linux packages (.AppImage / .deb) via @tauri-apps/cli..."
cd "$ROOT_DIR"
# shellcheck disable=SC2086
$RUNNER @tauri-apps/cli@2 build --bundles appimage,deb

if [[ -x "$TAURI_DIR/target/release/colab-dashboard" ]] && command -v sha256sum >/dev/null 2>&1; then
  REV="$(git -C "$ROOT_DIR" rev-parse HEAD 2>/dev/null || echo nogit)"
  DIRTY="$(git -C "$ROOT_DIR" status --porcelain --untracked-files=all -- \
    src-tauri ui/src ui/index.html ui/package.json ui/vite.config.ts ui/tsconfig.json colab-workers 2>/dev/null \
    | sha256sum | awk '{print $1}')"
  TREE_HASH="$(find \
    "$ROOT_DIR/src-tauri/src" "$ROOT_DIR/src-tauri/icons" \
    "$ROOT_DIR/src-tauri/Cargo.toml" "$ROOT_DIR/src-tauri/Cargo.lock" \
    "$ROOT_DIR/src-tauri/tauri.conf.json" "$ROOT_DIR/src-tauri/build.rs" \
    "$ROOT_DIR/ui/src" "$ROOT_DIR/ui/index.html" "$ROOT_DIR/ui/package.json" \
    "$ROOT_DIR/ui/vite.config.ts" "$ROOT_DIR/ui/tsconfig.json" "$ROOT_DIR/colab-workers" \
    \( -name target -o -name node_modules -o -name dist -o -name __pycache__ -o -name .pytest_cache \) -prune \
    -o -type f -printf '%p %s %T@\n' 2>/dev/null | LC_ALL=C sort | sha256sum | awk '{print $1}')"
  mkdir -p "$TAURI_DIR/target/release"
  printf '%s:%s:%s\n' "$REV" "$DIRTY" "$TREE_HASH" > "$TAURI_DIR/target/release/.build-fingerprint"
fi

BUNDLE_DIR="$TAURI_DIR/target/release/bundle"
ok "Linux bundles created under: $BUNDLE_DIR"
if [[ -d "$BUNDLE_DIR" ]]; then
  find "$BUNDLE_DIR" -maxdepth 2 -type f \( -name "*.AppImage" -o -name "*.deb" \) -print || true
  # SHA-256 sidecars (+ Ed25519 signatures when COLAB_DASHBOARD_UPDATE_SIGNING_KEY
  # is set) that the in-app updater verifies. Upload them with the bundles.
  info "Writing update checksum sidecars..."
  "$ROOT_DIR/scripts/release-checksums.sh" "$BUNDLE_DIR"
fi
