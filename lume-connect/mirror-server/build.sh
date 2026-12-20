#!/usr/bin/env bash
# Compiles the 100% native, zero-dependency Lume Mirror Android DEX server
# and writes it into crates/lume-sidecar/assets/lume-mirror-server.dex for
# embedding directly inside the `lume-sidecar` Rust binary.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")" && pwd)"
SDK="${ANDROID_SDK_ROOT:-${ANDROID_HOME:-/opt/android-sdk}}"
ANDROID_JAR="$(find "$SDK/platforms" -maxdepth 2 -name android.jar | sort -V | tail -n 1)"
D8_BIN="$(find "$SDK/build-tools" -maxdepth 2 -name d8 | sort -V | tail -n 1)"

if [[ -z "${ANDROID_JAR:-}" || -z "${D8_BIN:-}" ]]; then
  echo "error: android.jar or d8 not found under $SDK" >&2
  exit 1
fi

BUILD_DIR="$(mktemp -d)"
trap 'rm -rf "$BUILD_DIR"' EXIT

javac --release 11 -cp "$ANDROID_JAR" -d "$BUILD_DIR" \
  "$ROOT/src/com/lume/mirror/MirrorServer.java"

"$D8_BIN" --release --min-api 29 --output "$BUILD_DIR" \
  "$BUILD_DIR"/com/lume/mirror/*.class

OUT_DIR="$ROOT/../crates/lume-sidecar/assets"
mkdir -p "$OUT_DIR"
cp "$BUILD_DIR/classes.dex" "$OUT_DIR/lume-mirror-server.dex"
ls -lh "$OUT_DIR/lume-mirror-server.dex"
