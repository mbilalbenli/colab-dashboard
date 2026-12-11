//! `colab-dashboard blender <cmd>` / `colab-blender` command-line client for the
//! `/blender/v1/*` gateway (filled in by the CLI package).
//!
//! It never starts Tauri, never takes the single-instance lock and never writes the app
//! config; it builds its own Tokio runtime.

/// Runs the CLI with the arguments after the `blender` sub-command (or after `argv[0]` when
/// invoked as `colab-blender`) and returns the process exit code (see the exit-code table in
/// the Blender docs: 0 ok, 2 usage, 3 auth/config, 5 gateway unreachable, ...).
pub fn run(args: Vec<String>) -> i32 {
    let _ = args;
    eprintln!("colab-blender: this build does not include the Blender CLI yet");
    2
}
