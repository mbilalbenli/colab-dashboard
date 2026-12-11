#!/usr/bin/env bash
# Prints the PIDs of running Colab Dashboard *desktop app* (GUI) instances, one per line.
#
# The same executable also runs as
#   - the MCP stdio bridge   (`colab-dashboard --mcp ...`, started by AI clients), and
#   - the Blender CLI        (`colab-dashboard blender ...` or a `colab-blender` launcher),
# and all of them are named `colab-dashboard`. `pkill -x colab-dashboard` therefore also cuts an
# AI client's MCP connection and aborts a running `colab-blender` command. Restart scripts must
# stop only what this script prints:
#
#   scripts/gui-pids.sh | xargs -r kill -TERM
#
# The classification mirrors src-tauri/src/main.rs (`--mcp` anywhere in the arguments) and
# `blender_cli::dispatch_args` (first argument `blender`, or argv[0] / $ARGV0 named
# `colab-blender`). A process whose command line cannot be read is not printed.
#
# Test hooks: COLAB_DASHBOARD_PROC_ROOT (default /proc) and COLAB_DASHBOARD_CANDIDATE_PIDS
# (space separated; default: `pgrep -x colab-dashboard`).
set -u

PROC_ROOT="${COLAB_DASHBOARD_PROC_ROOT:-/proc}"

is_blender_launcher() {
  local base="${1##*/}"
  base="${base##*\\}"
  base="${base,,}"
  [[ "$base" == "colab-blender" || "$base" == "colab-blender.exe" ]]
}

is_gui_pid() {
  local pid="$1"
  local cmdline="$PROC_ROOT/$pid/cmdline"
  [[ -r "$cmdline" ]] || return 1
  local -a argv=()
  mapfile -d '' -t argv < "$cmdline" 2>/dev/null || return 1
  (( ${#argv[@]} > 0 )) || return 1

  is_blender_launcher "${argv[0]}" && return 1
  [[ "${argv[1]:-}" == "blender" ]] && return 1
  local arg
  for arg in "${argv[@]:1}"; do
    [[ "$arg" == "--mcp" ]] && return 1
  done

  # AppImage launchers pass the invoked name in $ARGV0.
  local environ="$PROC_ROOT/$pid/environ"
  if [[ -r "$environ" ]]; then
    local entry
    while IFS= read -r -d '' entry; do
      if [[ "$entry" == ARGV0=* ]] && is_blender_launcher "${entry#ARGV0=}"; then
        return 1
      fi
    done < "$environ" 2>/dev/null
  fi
  return 0
}

if [[ -n "${COLAB_DASHBOARD_CANDIDATE_PIDS+x}" ]]; then
  candidates="$COLAB_DASHBOARD_CANDIDATE_PIDS"
else
  candidates="$(pgrep -x colab-dashboard 2>/dev/null || true)"
fi

for pid in $candidates; do
  [[ "$pid" =~ ^[0-9]+$ ]] || continue
  if is_gui_pid "$pid"; then
    printf '%s\n' "$pid"
  fi
done
exit 0
