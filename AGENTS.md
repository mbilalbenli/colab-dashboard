# AGENTS.md — Colab Dashboard

Guidance and mandatory rules for AI coding agents working in this repository.

## Critical Build & Local Deploy Rules

### 1. ALWAYS Build Release Binaries with `--features custom-protocol`
- **NEVER** run bare `cargo build --release` when building the desktop binary for local execution or deployment.
- Without `--features custom-protocol`, Tauri v2 compiles in dev-URL mode and loads `build.devUrl` (`http://localhost:5173` in `src-tauri/tauri.conf.json`) instead of embedding `ui/dist`. If another unrelated local app is running on port `5173`, the Colab Dashboard window will silently display that other app.
- Always build the frontend first, then compile the Rust release binary with `custom-protocol` enabled:
  ```bash
  cd ui && bun run build
  cd ../src-tauri && cargo build --release --features custom-protocol
  ```
- Alternatively, use the repo scripts (`./scripts/setup.sh`, `./scripts/build-linux.sh`, or `./run.sh --rebuild`), which already include `--features custom-protocol` or `tauri build`.

### 2. Restarting the Local Desktop App Safely
- Colab Dashboard enforces a single running desktop instance via a Unix socket (`acquire_single_instance()` in `src-tauri/src/lib.rs`). Launching a new binary while an older instance is still running only focuses the old instance and exits.
- Stop the existing process by exact executable name (avoid `pkill -f`, which can match the shell command itself) before starting the newly built binary:
  ```bash
  pkill -TERM -x colab-dashboard 2>/dev/null || true
  sleep 1.5
  nohup /path/to/src-tauri/target/release/colab-dashboard >/tmp/colab-dashboard.log 2>&1 </dev/null &
  ```

## Repository Map

- `src-tauri/` — Tauri v2 Rust backend (Colab CLI orchestration, watchdog, multi-account management, embedded OpenAI/Anthropic API server, MCP server, updater, system tray).
  - `src-tauri/src/lib.rs` — App bootstrap, single-instance lock, Linux/KDE desktop icon integration (`ensure_linux_desktop_integration`), tray setup, and Tauri command registration.
  - `src-tauri/src/tray.rs` — System tray numeric badge renderer (live active machine count), dynamic tooltip/menu, and compact `#/tray-detail` resource window.
  - `src-tauri/src/machines.rs` — Active Colab runtime discovery (`colab sessions`), external unassign helper, and live GPU/CPU/RAM/Disk probing.
  - `src-tauri/src/watchdog.rs` — Background polling for service health, CU usage, and session ingestion.
  - `src-tauri/src/blender_gateway.rs` — Blender `/blender/v1/*` gateway routes (CORS-free, key-guarded proxy to the VM worker) and the `pre_stop` flush/rescue hook.
  - `src-tauri/src/blender_cli.rs` — `colab-dashboard blender ...` / `colab-blender` CLI (dispatched from `main.rs` before the GUI and `--mcp`; never calls `AppConfig::load()`).
  - `src-tauri/src/skills.rs` — Agent skill (`skills/colab-blender/SKILL.md`) and CLI shortcut installer.
- `ui/` — React + TypeScript + Vite frontend (`bun` preferred; `npm` supported).
  - `ui/src/main.tsx` — Entrypoint routing `#/tray-detail` to `TrayDetailView` and default to `App`.
  - `ui/src/components/TrayDetailView.tsx` — Compact tray resource monitor window.
  - `ui/src/components/MachinesPage.tsx` — Full machines & credit usage page.
- `colab-workers/` — Remote GPU worker servers (Qwen VL, FLUX, Turkish TTS, headless Blender in `blender_server.py`).
- `skills/` — Agent skills embedded in the binary (`skills/colab-blender/SKILL.md`, `metadata.version` bumped when the text changes).
- `docs/` — Extra documentation (`backend-config.md`, `frontend-onboarding.md`, `blender.md`).
- `scripts/` — Setup, Linux/Windows build scripts, and helper tooling.
- `e2e/` — End-to-end test suite.

## Testing & Verification

Before committing or cutting a release, run both suites and verify the frontend build:
```bash
cd src-tauri && cargo test
cd ../ui && bun run test -- --run && bun run build
```

## Linux / KDE Plasma Icon & Tray Integration

- On Linux Wayland/KDE Plasma, taskbar and Alt+Tab icons are matched via `.desktop` files and `KSycoca`.
- `ensure_linux_desktop_integration()` in `src-tauri/src/lib.rs` writes `32x32`, `128x128`, `256x256`, and `512x512` PNGs as both `colab-dashboard.png` and `io.github.colab-dashboard.png` under `~/.local/share/icons/hicolor/`, writes `colab-dashboard.desktop` and `io.github.colab-dashboard.desktop` using an absolute `Icon=` path, and refreshes `gtk-update-icon-cache`, `update-desktop-database`, and `kbuildsycoca6` before creating the GTK window.
- Keep all window/tray icons synced with `src-tauri/icons/`.

## Release Policy (Not Every Task Requires a Release)

- **Normal development, bug fixes, refactors, and documentation updates do NOT require a GitHub Release or version bump.** Commit directly to `main` and rely on `./run.sh` for local `--features custom-protocol` builds.
- Only cut a new release (`vX.Y.Z` git tag + GitHub Release) when the user explicitly requests a release or a milestone release bundle is ready.
- Never push `v*` tags automatically as part of routine coding tasks.

## Version Bump & Release Checklist

When releasing a new version `vX.Y.Z`, update the version string in all of these files:
1. `src-tauri/Cargo.toml`
2. `src-tauri/Cargo.lock` (updated automatically by `cargo test` / `cargo build`)
3. `src-tauri/tauri.conf.json`
4. `ui/package.json`
5. `ui/src/api/tauri.ts` (mock fallback version in `checkForUpdates`)
6. `ui/src/components/SettingsPage.tsx` (fallback version display)
