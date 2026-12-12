#!/usr/bin/env bash
# Builds src-tauri/python-bundle/mac-arm64 and mac-x64: a private Python 3.12 (python-build-standalone)
# per processor, each with the bridges package installed. The Mac app is universal and picks the
# folder that matches the running processor (see src-tauri/src/bundled.rs).
#   scripts/bundle-python.sh [bridges-folder] [python-to-run-the-smoke-test]
set -euo pipefail

TAG="20261211"
PY="3.12.16"
# One line per processor: processor, folder in the app, uv platform, checksum of the download.
TARGETS="
aarch64 mac-arm64 aarch64-apple-darwin d23c2f686408b109ed02e3ad3aa23cbd7dcc2da2cc98b52a7992f1b368a74d97
x86_64 mac-x64 x86_64-apple-darwin d642d077d284f2cb95c9ddef23f186257f3383ea6a8d249c54cb4129f6f0a88e
"

HERE="$(cd "$(dirname "$0")" && pwd)"
ROOT="$(cd "$HERE/.." && pwd)"
BRIDGES="${1:-$ROOT/../architecture-apps-mcp/server}"
HOST_PYTHON="${2:-python3}"
BRIDGES="$(cd "$BRIDGES" && pwd)"
CACHE="$ROOT/target/bundle-cache"
mkdir -p "$CACHE"

sha256() { if command -v sha256sum >/dev/null; then sha256sum "$1" | cut -d' ' -f1; else shasum -a 256 "$1" | cut -d' ' -f1; fi; }

echo "$TARGETS" | while read -r arch dir triple sum; do
  [ -n "$arch" ] || continue
  file="cpython-$PY+$TAG-$arch-apple-darwin-install_only.tar.gz"
  archive="$CACHE/$file"
  if [ ! -f "$archive" ]; then
    curl -fsSL -o "$archive" "https://github.com/astral-sh/python-build-standalone/releases/download/$TAG/${file//+/%2B}"
  fi
  [ "$(sha256 "$archive")" = "$sum" ] || { echo "Checksum mismatch for $file" >&2; exit 1; }

  out="$ROOT/src-tauri/python-bundle/$dir"
  rm -rf "$out" "$CACHE/extract-$arch"
  mkdir -p "$CACHE/extract-$arch"
  tar -xzf "$archive" -C "$CACHE/extract-$arch"
  mv "$CACHE/extract-$arch/python" "$out"
  rm -rf "$CACHE/extract-$arch"

  site="$out/lib/python3.12/site-packages"
  # Dependencies as wheels for this processor (works for either one from any Mac), then the bridges.
  # uv does the installing; where the network breaks TLS, set UV_SYSTEM_CERTS=true.
  uv pip install --target "$site" --python-version 3.12 --python-platform "$triple" --only-binary :all: \
    "mcp==2.3.0" "dulwich==1.2.21" "pyobjc-framework-Quartz==13.0"
  uv pip install --target "$site" --python-version 3.12 --no-deps "$BRIDGES"

  rm -rf "$out/include" "$out/lib/python3.12/test" "$out/lib/python3.12/idlelib" "$out/lib/python3.12/tkinter" "$out/lib/tcl"* "$out/lib/tk"* "$out/lib/itcl"* 2>/dev/null || true
  # Ad-hoc sign every Mach-O (python3, dylibs, .so): the wheels and the downloads are signed for
  # someone else or not at all, and macOS refuses to load a changed one.
  find "$out" -type f | while read -r f; do
    if file -b "$f" | grep -q "Mach-O"; then codesign --force -s - "$f"; fi
  done
  find "$out" -type d -name __pycache__ -prune -exec rm -rf {} +
done

# Smoke: the one that runs on this Mac must start the keeper and report six apps.
case "$(uname -m)" in arm64) run=mac-arm64;; *) run=mac-x64;; esac
"$HOST_PYTHON" "$HERE/smoke_keeper.py" "$ROOT/src-tauri/python-bundle/$run/bin/python3"
echo "Bundled Python ready: $ROOT/src-tauri/python-bundle"
