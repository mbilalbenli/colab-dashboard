# Packages and Runtime Dependencies

Tracks third-party packages added for TTS workers and optional Linux runtime dependencies.

## TTS Worker Packages (Python / Colab VM)

Installed alongside `colab-workers/requirements/tts_base.txt` by `src-tauri/src/colab/worker.rs` (`pip_packages_for_service`):

| Package | Version | Source | Purpose |
| --- | --- | --- | --- |
| `kokoro` | `==0.9.4` | `colab-workers/requirements/tts_kokoro.txt` | Kokoro TTS engine (brings `misaki[en]` and `espeakng-loader`) |
| `qwen-tts` | `==0.1.1` | `colab-workers/requirements/tts_qwen3.txt` | Qwen3-TTS synthesis engine |

## Optional Linux Launcher Splash Dependencies (`run.sh`)

Used when a graphical session is active and splash is enabled (gracefully degrades to no splash):

- **Splash backends (auto-detected in order):** `python3` with PyGObject (`gi` / GTK 3.0), `zenity`, or `kdialog` paired with `qdbus6`/`qdbus`.
- **X11 window-readiness probes (optional):** `xdotool`, `wmctrl`, or `xprop` (Wayland falls back to single-instance socket + `WebKitWebProcess` detection).
- **Desktop notifications (optional):** `notify-send` for non-terminal rebuild/error alerts.

## Optional Linux Audio Playback Dependencies (`src-tauri/src/audio_playback.rs`)

Prevents WebKit2GTK `<audio>` aborts on Linux when GStreamer plugins are absent:

- **In-WebView `<audio>`:** GStreamer `gst-plugins-good` providing `autoaudiosink` (`libgstautodetect.so`) and `wavparse` (`libgstwavparse.so`), probed via `gst-inspect-1.0` (falls back to plugin directory `.so` scan).
- **Native out-of-process fallback players:** `pw-play`, `paplay`, `ffplay`, `mpv`, `aplay` (WAV order); `ffplay`, `mpv`, `pw-play`, `paplay` (MP3 order).

## Video Studio

The video VM uses Diffusers, Transformers and Accelerate with Colab PyTorch.
See colab-workers/requirements/video.txt for pins. imageio-ffmpeg supplies
the H.264 encoder and the minterpolate filter. The worker test environment pins the same FFmpeg distribution.

HyperFlow adds the [official Python package](https://github.com/Video-Rebirth/hyperflow-h3-flash)
at the commit pinned in video_flash.txt. SANA installs video_sana.txt instead of
video.txt because the [NVlabs inference code](https://github.com/NVlabs/Sana)
uses different Transformers, Diffusers and Hub versions. The adapter verifies
the source archive digest and pins the text encoder, video VAE and checkpoint
revisions. Model weights are downloaded on the VM and follow their own licenses.
