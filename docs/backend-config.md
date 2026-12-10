# Backend configuration, environment overrides, and version coexistence

All overrides are optional and have safe defaults. Invalid values never abort startup;
since this release each one is reported once at startup as a `config.env_invalid: ...`
warning in the log (see `src-tauri/src/env_check.rs`). Secrets are never echoed.

## Environment variables

| Variable | Default | Purpose |
|---|---|---|
| `COLAB_WATCHDOG_TICK_SECS` | `15` | Watchdog tick (positive integer seconds). |
| `COLAB_USAGE_POLL_INTERVAL_SECS` | `60` | Idle CU usage poll interval. |
| `COLAB_UPSTREAM_TIMEOUT_SECS` | `300` | Read timeout for proxied worker requests. |
| `COLAB_SSH_LAUNCH_TIMEOUT_SECS` | `120` | Remote worker launch timeout. |
| `OAUTH_CALLBACK_TIMEOUT_SECS` | built-in | Wait for the browser OAuth redirect. |
| `COLAB_API_BASE_URL` | Colab API | Override Colab API base (http/https URL). Test doubles only. |
| `OAUTH_AUTH_URL`, `OAUTH_TOKEN_URL`, `OAUTH_USERINFO_URL` | Google endpoints | OAuth endpoint overrides (http/https). |
| `COLAB_OAUTH_CLIENT_ID` / `COLAB_OAUTH_CLIENT_SECRET` | none | Own OAuth client; set both. |
| `COLAB_OAUTH_CLIENT_CONFIG` | none | Path to an OAuth client JSON file. |
| `COLAB_CLI_TOKEN_PATH` | CLI default | Path of the colab CLI token file to import. |
| `COLAB_DASHBOARD_UPDATE_REPO` | project repo | `owner/repo` the updater reads releases from. |
| `COLAB_DASHBOARD_UPDATE_API_BASE` | GitHub API | Updater API base. Security: the updater downloads and installs binaries from this source, so never point it at an untrusted host. |
| `COLAB_DISABLE_NOTIFICATIONS` | off | `1/true/yes/on` disables OS notifications (case-insensitive). |
| `COLAB_DASHBOARD_LOG_FORMAT` | `compact` | `json` for structured logs. |
| `RUST_LOG` | `colab_dashboard_lib=info` | Standard tracing filter; an unparsable value is reported and the default used. |

## config.json (`<config dir>/colab-dashboard/config.json`)

Every key is optional (`#[serde(default)]`); a missing key takes its default.

### Rolling back / running an older build against a newer config

* Keys the running build does not know are preserved on save (`unknown_fields`), so
  rollback followed by roll-forward does not lose the newer version's settings.
* Values the running build cannot parse (for example a GPU type added later) no longer make the
  whole file unreadable. Parsable keys, services and custom models are kept, the rest reset to
  defaults, a verbatim copy is saved as `config.json.unreadable.<ms>` and a
  `config.salvaged_unreadable_values` warning is logged. Restore that copy when moving forward again.
* A file that is not a JSON object at all is renamed to `config.json.corrupt.<ms>` as before.

### Feature flags

Rollout flags are plain booleans in `config.json` (`auto_wake`, `fast_gpu_fallback`, `mcp_enabled`,
`mcp_require_approval`, `use_drive_cache`, `auto_check_updates`). A new flag must default to the
safe/old behaviour via `#[serde(default = ...)]`, so an old config enables nothing unexpectedly and
turning the flag off in `config.json` is the rollback.

## Two versions at once

The desktop app is single-instance per user: the Unix socket name is derived from the config dir
only (not the version). Starting a new build while an old one runs just focuses the old window and
exits, so after an update the old process must be quit first (the updater does this on restart).
Both versions share config, data, and the API/MCP ports; run them side by side only with separate
`XDG_CONFIG_HOME`/`XDG_RUNTIME_DIR` and different `api_port`/`mcp_port`.

## Known gaps

* Colab worker VMs install their Python packages unpinned (`pip_packages_for_service` in
  `src-tauri/src/colab/worker.rs`) because they must track Colab's preinstalled torch stack; a
  breaking upstream release can break a fresh runtime.
