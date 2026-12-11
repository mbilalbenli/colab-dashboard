#!/usr/bin/env bash
# Writes the update-verification sidecars the in-app updater checks
# (src-tauri/src/updater.rs) next to each release asset:
#
#   <asset>.sha256       `sha256sum` format: "<hex>  <asset name on GitHub>"
#   <asset>.sha256.sig   raw 64-byte Ed25519 signature over <asset>.sha256
#                        (only when COLAB_DASHBOARD_UPDATE_SIGNING_KEY is set)
#
# Upload both files to the GitHub Release together with the asset.
#
# Usage:
#   scripts/release-checksums.sh <asset-or-dir>...    write sidecars
#   scripts/release-checksums.sh --keygen <priv.pem>   create a signing key and
#                                                     print the public key to
#                                                     build with
#   scripts/release-checksums.sh --pubkey <priv.pem>   print the public key
#
# Directories are searched up to 3 levels deep for *.AppImage,
# *.deb, *.exe, *.msi and *.dmg files.
# A `tools/` directory is skipped: `tauri build` keeps the linuxdeploy
# AppImages it downloads there, and they are not release assets.
#
# Signing: COLAB_DASHBOARD_UPDATE_SIGNING_KEY=<path to Ed25519 PEM private key>.
# The app verifies signatures only when built with
# COLAB_DASHBOARD_UPDATE_PUBKEY=<output of --pubkey>; once that is set, every
# release MUST ship .sha256.sig files or the in-app update is refused.
set -euo pipefail

die() { printf '[release-checksums] error: %s\n' "$*" >&2; exit 1; }
need() { command -v "$1" >/dev/null 2>&1 || die "'$1' is required"; }

pubkey_b64() {
  need openssl
  # The last 32 bytes of the DER SubjectPublicKeyInfo are the raw Ed25519 key.
  openssl pkey -in "$1" -pubout -outform DER | tail -c 32 | base64 | tr -d '\n'
  printf '\n'
}

case "${1:-}" in
  --keygen)
    [[ -n "${2:-}" ]] || die "usage: $0 --keygen <priv.pem>"
    [[ ! -e "$2" ]] || die "$2 already exists; refusing to overwrite a signing key"
    need openssl
    (umask 077 && openssl genpkey -algorithm ed25519 -out "$2")
    printf 'Private key written to %s (keep it secret, e.g. as a CI secret).\n' "$2" >&2
    printf 'Build the app with COLAB_DASHBOARD_UPDATE_PUBKEY set to:\n' >&2
    pubkey_b64 "$2"
    exit 0
    ;;
  --pubkey)
    [[ -n "${2:-}" ]] || die "usage: $0 --pubkey <priv.pem>"
    pubkey_b64 "$2"
    exit 0
    ;;
  ""|-h|--help)
    sed -n '2,24p' "$0" | sed 's/^# \{0,1\}//'
    [[ -n "${1:-}" ]] && exit 0 || exit 1
    ;;
esac

if command -v sha256sum >/dev/null 2>&1; then
  sha256_of() { sha256sum "$1" | awk '{print $1}'; }
elif command -v shasum >/dev/null 2>&1; then
  sha256_of() { shasum -a 256 "$1" | awk '{print $1}'; }
else
  die "sha256sum or shasum is required"
fi

KEY="${COLAB_DASHBOARD_UPDATE_SIGNING_KEY:-}"
if [[ -n "$KEY" ]]; then
  [[ -f "$KEY" ]] || die "COLAB_DASHBOARD_UPDATE_SIGNING_KEY=$KEY is not a file"
  need openssl
fi

assets=()
for arg in "$@"; do
  if [[ -d "$arg" ]]; then
    while IFS= read -r -d '' f; do assets+=("$f"); done < <(
      find "$arg" -maxdepth 3 -type d -name tools -prune -o \
        -type f \( -name '*.AppImage' -o -name '*.deb' \
        -o -name '*.exe' -o -name '*.msi' -o -name '*.dmg' \) -print0 | sort -z)
  elif [[ -f "$arg" ]]; then
    assets+=("$arg")
  else
    die "$arg does not exist"
  fi
done
[[ ${#assets[@]} -gt 0 ]] || die "no release assets found in: $*"

for asset in "${assets[@]}"; do
  # GitHub turns spaces in uploaded asset names into dots
  # ("Colab Dashboard_x.AppImage" -> "Colab.Dashboard_x.AppImage"); record the
  # name the release will actually carry.
  name="$(basename "$asset" | tr ' ' '.')"
  sidecar="$asset.sha256"
  printf '%s  %s\n' "$(sha256_of "$asset")" "$name" > "$sidecar"
  printf '%s\n' "$sidecar"
  if [[ -n "$KEY" ]]; then
    openssl pkeyutl -sign -rawin -inkey "$KEY" -in "$sidecar" -out "$sidecar.sig"
    printf '%s\n' "$sidecar.sig"
  fi
done
