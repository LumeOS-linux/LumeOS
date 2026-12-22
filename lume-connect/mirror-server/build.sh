#!/usr/bin/env bash
# Compiles the 100% native, zero-dependency Lume Mirror Android DEX server
# and writes it into apps/lume-mirror/assets/lume-mirror-server.dex for
# embedding inside the `lume-mirror` binary.
#
#   build.sh          writes it, and its sum into apps/lume-mirror/assets/README.md
#   build.sh --check  makes it anew elsewhere and compares it with the one there
#
# The versions are fixed: the same ones give the same bytes.
set -euo pipefail

JDK=17
PLATFORM=android-36
TOOLS=36.0.0

ROOT="$(cd "$(dirname "$0")" && pwd)"
ASSETS="$ROOT/../../apps/lume-mirror/assets"
SDK="${ANDROID_SDK_ROOT:-${ANDROID_HOME:-/opt/android-sdk}}"
ANDROID_JAR="$SDK/platforms/$PLATFORM/android.jar"
D8_BIN="$SDK/build-tools/$TOOLS/d8"
JAVAC="${JAVA_HOME:+$JAVA_HOME/bin/}javac"
NAME=lume-mirror-server.dex

fail() {
  echo "error: $*" >&2
  exit 1
}

[[ -f "$ANDROID_JAR" ]] || fail "no $ANDROID_JAR: sdkmanager 'platforms;$PLATFORM'"
[[ -x "$D8_BIN" ]] || fail "no $D8_BIN: sdkmanager 'build-tools;$TOOLS'"
javac_is="$("$JAVAC" -version 2>&1)" || fail "no javac: set JAVA_HOME to a JDK $JDK"
[[ "$javac_is" == "javac $JDK."* ]] || fail "$javac_is: set JAVA_HOME to a JDK $JDK"

BUILD_DIR="$(mktemp -d)"
trap 'rm -rf "$BUILD_DIR"' EXIT

"$JAVAC" --release 11 -cp "$ANDROID_JAR" -d "$BUILD_DIR" \
  "$ROOT/src/com/lume/mirror/MirrorServer.java"

"$D8_BIN" --release --min-api 29 --output "$BUILD_DIR" \
  "$BUILD_DIR"/com/lume/mirror/*.class

sum_of() { sha256sum "$1" | cut -d ' ' -f 1; }
SUM="$(sum_of "$BUILD_DIR/classes.dex")"

if [[ "${1:-}" == --check ]]; then
  there="$(sum_of "$ASSETS/$NAME")"
  written="$(grep -oE '\b[0-9a-f]{64}\b' "$ASSETS/README.md")"
  [[ "$there" == "$written" ]] || fail "$NAME is $there, its README says $written"
  [[ "$there" == "$SUM" ]] || fail "$NAME is $there, its source makes $SUM"
  echo "$NAME is what its source makes: $SUM"
  exit 0
fi

cp "$BUILD_DIR/classes.dex" "$ASSETS/$NAME"
sed -i -E "s/\b[0-9a-f]{64}\b/$SUM/" "$ASSETS/README.md"
echo "$NAME: $SUM"
