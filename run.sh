#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
BIN_PATH="$ROOT_DIR/src-tauri/target/release/colab-dashboard"
UI_DIST="$ROOT_DIR/ui/dist"
STAMP_FILE="$ROOT_DIR/src-tauri/target/release/.build-rev"

export PATH="$HOME/.local/bin:$HOME/.cargo/bin:$HOME/.bun/bin:$PATH"

REBUILD=false
NO_BUILD=false
for arg in "$@"; do
  case "$arg" in
    --rebuild) REBUILD=true ;;
    --no-build) NO_BUILD=true ;;
  esac
done

CURRENT_REV=""
if command -v git >/dev/null 2>&1 && git -C "$ROOT_DIR" rev-parse --is-inside-work-tree >/dev/null 2>&1; then
  CURRENT_REV="$(git -C "$ROOT_DIR" rev-parse HEAD 2>/dev/null || true)"
fi

needs_rebuild() {
  if [[ "$REBUILD" == "true" ]]; then
    return 0
  fi
  if [[ ! -x "$BIN_PATH" || ! -d "$UI_DIST" ]]; then
    return 0
  fi
  if [[ -n "$CURRENT_REV" ]]; then
    if [[ ! -f "$STAMP_FILE" ]] || [[ "$(cat "$STAMP_FILE" 2>/dev/null || true)" != "$CURRENT_REV" ]]; then
      return 0
    fi
  fi

  local watch_paths=()
  local candidate
  for candidate in \
    "$ROOT_DIR/src-tauri/src" \
    "$ROOT_DIR/src-tauri/icons" \
    "$ROOT_DIR/src-tauri/Cargo.toml" \
    "$ROOT_DIR/src-tauri/Cargo.lock" \
    "$ROOT_DIR/src-tauri/tauri.conf.json" \
    "$ROOT_DIR/src-tauri/build.rs" \
    "$ROOT_DIR/ui/src" \
    "$ROOT_DIR/ui/index.html" \
    "$ROOT_DIR/ui/package.json" \
    "$ROOT_DIR/ui/vite.config.ts" \
    "$ROOT_DIR/ui/tsconfig.json" \
    "$ROOT_DIR/colab-workers"
  do
    if [[ -e "$candidate" ]]; then
      watch_paths+=("$candidate")
    fi
  done

  if [[ ${#watch_paths[@]} -gt 0 ]]; then
    if find "${watch_paths[@]}" -type f -newer "$BIN_PATH" -print -quit 2>/dev/null | grep -q .; then
      return 0
    fi
  fi

  return 1
}

DID_REBUILD=false
if [[ "$NO_BUILD" == "false" ]] && needs_rebuild; then
  echo "[run] Build is missing or out of date — rebuilding via scripts/setup.sh..."
  # Low priority so a rebuild does not starve other work on this machine.
  nice -n 10 "$ROOT_DIR/scripts/setup.sh"
  if [[ -n "$CURRENT_REV" ]]; then
    mkdir -p "$(dirname "$STAMP_FILE")"
    printf '%s\n' "$CURRENT_REV" > "$STAMP_FILE"
  fi
  DID_REBUILD=true
fi

running_differs() {
  local expected
  expected="$(readlink -f "$BIN_PATH" 2>/dev/null || printf '%s' "$BIN_PATH")"
  local pid exe
  while IFS= read -r pid; do
    [[ -n "$pid" ]] || continue
    if [[ -r "/proc/$pid/exe" ]]; then
      exe="$(readlink -f "/proc/$pid/exe" 2>/dev/null || true)"
      if [[ -n "$exe" && "$exe" != "$expected" ]]; then
        return 0
      fi
    fi
  done < <(pgrep -x colab-dashboard 2>/dev/null || true)
  return 1
}

if [[ "$DID_REBUILD" == "true" ]] || running_differs; then
  if pgrep -x colab-dashboard >/dev/null 2>&1; then
    echo "[run] Stopping older running Colab Dashboard instance..."
    pkill -TERM -x colab-dashboard 2>/dev/null || true
    # Give it up to 10 s to shut down cleanly (tunnels, child processes) before forcing it.
    for _ in $(seq 1 20); do
      pgrep -x colab-dashboard >/dev/null 2>&1 || break
      sleep 0.5
    done
    if pgrep -x colab-dashboard >/dev/null 2>&1; then
      pkill -KILL -x colab-dashboard 2>/dev/null || true
      sleep 0.5
    fi
  fi
fi

echo "[run] Launching Colab Dashboard..."
exec "$BIN_PATH"
