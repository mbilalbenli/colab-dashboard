fn main() {
    tauri_build::build();

    // S18: a release build without `--features custom-protocol` loads `build.devUrl`
    // (http://localhost:5173) instead of the embedded UI. Warn loudly, but never fail the build.
    let profile = std::env::var("PROFILE").unwrap_or_default();
    if profile == "release" && tauri_build::is_dev() {
        println!(
            "cargo:warning=release build compiled in Tauri dev-URL mode: the window will load http://localhost:5173 instead of the embedded UI. Build with `--features custom-protocol` (see AGENTS.md)."
        );
    }
}
