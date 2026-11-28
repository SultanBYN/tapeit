#!/usr/bin/env bash
# Download the pinned FFmpeg build for a Rust target triple into
# src-tauri/binaries/ffmpeg-<triple>[.exe] (the Tauri externalBin sidecar),
# verifying its SHA-256.
#
#   scripts/fetch-ffmpeg.sh                     # host triple (from rustc)
#   scripts/fetch-ffmpeg.sh aarch64-apple-darwin
#
# Bundled builds are GPLv3 (libx264); see src-tauri/licenses/FFmpeg-NOTICE.txt.
# Keep this table in sync with scripts/fetch-ffmpeg.ps1.
set -euo pipefail

RELEASE="https://github.com/eugeneware/ffmpeg-static/releases/download/b6.1.1"

triple="${1:-$(rustc -vV | sed -n 's/^host: //p')}"
case "$triple" in
  x86_64-pc-windows-msvc)
    asset=ffmpeg-win32-x64;    sha=04e1307997530f9cf2fe35cba2ca7e8875ca91da02f89d6c7243df819c94ad00; ext=.exe ;;
  aarch64-apple-darwin)
    asset=ffmpeg-darwin-arm64; sha=a90e3db6a3fd35f6074b013f948b1aa45b31c6375489d39e572bea3f18336584; ext= ;;
  x86_64-apple-darwin)
    asset=ffmpeg-darwin-x64;   sha=ebdddc936f61e14049a2d4b549a412b8a40deeff6540e58a9f2a2da9e6b18894; ext= ;;
  x86_64-unknown-linux-gnu)
    asset=ffmpeg-linux-x64;    sha=e7e7fb30477f717e6f55f9180a70386c62677ef8a4d4d1a5d948f4098aa3eb99; ext= ;;
  *)
    echo "fetch-ffmpeg: no pinned FFmpeg build for target '$triple'" >&2; exit 1 ;;
esac

root="$(cd "$(dirname "$0")/.." && pwd)"
dest_dir="$root/src-tauri/binaries"
dest="$dest_dir/ffmpeg-$triple$ext"
mkdir -p "$dest_dir"

sha256() {
  if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1" | cut -d' ' -f1
  else shasum -a 256 "$1" | cut -d' ' -f1; fi
}

if [ -s "$dest" ] && [ "$(sha256 "$dest")" = "$sha" ]; then
  echo "fetch-ffmpeg: $dest is up to date"
  exit 0
fi

tmp="$(mktemp "$dest_dir/.ffmpeg-download.XXXXXX")"
trap 'rm -f "$tmp"' EXIT

echo "fetch-ffmpeg: downloading $asset for $triple"
curl -fsSL --retry 3 -o "$tmp" "$RELEASE/$asset"

actual="$(sha256 "$tmp")"
if [ "$actual" != "$sha" ]; then
  echo "fetch-ffmpeg: SHA-256 mismatch for $asset" >&2
  echo "  expected $sha" >&2
  echo "  actual   $actual" >&2
  exit 1
fi

chmod +x "$tmp"
mv -f "$tmp" "$dest"
trap - EXIT
echo "fetch-ffmpeg: wrote $dest ($(wc -c < "$dest" | tr -d ' ') bytes)"
