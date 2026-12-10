#!/usr/bin/env bash
# Prune stale build output of this project's own crates from src-tauri/target.
#
# Cargo keeps every past build of a crate in its own hash directory and never
# removes the old ones, so target/ grows by gigabytes per day of active work.
# This removes the stale copies of *our* crates only (they are rebuilt on every
# source change anyway); dependency builds are left alone, so builds stay fast.
#
# A unit is pruned when it has not been written for PRUNE_DAYS days, but the
# PRUNE_KEEP newest units per crate are always kept. Deleting a unit that is
# still current is harmless: cargo simply rebuilds that one unit.
#
# Usage: scripts/prune-target.sh [--dry-run]
#   PRUNE_DAYS (default 3), PRUNE_KEEP (default 20)
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TARGET_DIR="$ROOT_DIR/src-tauri/target"
DAYS="${PRUNE_DAYS:-3}"
KEEP="${PRUNE_KEEP:-20}"
DRY_RUN=false
[[ "${1:-}" == "--dry-run" ]] && DRY_RUN=true

# Crate names as they appear under target/<profile>/build/ and incremental/.
OWN_CRATES=(colab-dashboard colab_dashboard colab_dashboard_lib build_script_build)

[[ -d "$TARGET_DIR" ]] || exit 0

cutoff=$(( $(date +%s) - DAYS * 86400 ))
freed=0

# Newest modification time (epoch seconds) of a directory and its first two levels.
newest_mtime() {
  find "$1" -maxdepth 2 -printf '%T@\n' 2>/dev/null | sort -rn | head -1 | cut -d. -f1
}

# prune_group <dir>...: the dirs are variants of the same crate.
prune_group() {
  (( $# > 0 )) || return 0
  local entries=() d
  for d in "$@"; do
    entries+=("$(newest_mtime "$d") $d")
  done
  local i=0 line mtime path size
  while IFS= read -r line; do
    i=$((i + 1))
    mtime="${line%% *}"
    path="${line#* }"
    (( i <= KEEP )) && continue
    (( mtime >= cutoff )) && continue
    size=$(du -sk "$path" 2>/dev/null | cut -f1)
    freed=$((freed + size))
    if [[ "$DRY_RUN" == "true" ]]; then
      echo "would remove: ${path#"$ROOT_DIR"/}"
    else
      rm -rf -- "$path"
    fi
  done < <(printf '%s\n' "${entries[@]}" | sort -rn)
}

shopt -s nullglob
for profile_dir in "$TARGET_DIR"/*/; do
  for crate in "${OWN_CRATES[@]}"; do
    # New cargo layout: target/<profile>/build/<crate>/<hash>/
    prune_group "$profile_dir"build/"$crate"/*/
    # Incremental caches: target/<profile>/incremental/<crate>-<hash>/
    prune_group "$profile_dir"incremental/"$crate"-*/
  done
done

if (( freed > 0 )); then
  verb="freed"; [[ "$DRY_RUN" == "true" ]] && verb="would free"
  echo "[prune-target] $verb $((freed / 1024)) MiB of stale build output"
fi
