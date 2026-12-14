#!/usr/bin/env bash
# Build the Lume Connect Android companion, SDK, and companion widgets locally with Gradle.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")" && pwd)"
MODE="debug"
SIGNING_FILE="${LUME_SIGNING:-}"

usage() {
  cat <<'EOF'
Usage: ./android/build.sh [OPTIONS]

Build the Lume Connect Android modules (:sdk, :app, :widgets) using Gradle.

Options:
  --debug              Build debug APKs (default)
  --release            Build release APKs (uses debug keystore unless --signing / LUME_SIGNING is set)
  --signing <path>     Path to a Gradle signing properties file passed as -Plume.signing=<path>
  -h, --help           Show this help message

Environment variables:
  LUME_SIGNING         Optional path to a signing properties file for release builds
  LUME_VERSION_CODE    Override Android versionCode (defaults to UTC epoch minutes)
  LUME_VERSION_NAME    Override Android versionName (defaults to YYYYMMDD.HHMM-<git-sha>)
EOF
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --debug)
      MODE="debug"
      shift
      ;;
    --release)
      MODE="release"
      shift
      ;;
    --signing)
      if [[ $# -lt 2 ]]; then
        echo "error: --signing requires a path argument" >&2
        exit 2
      fi
      SIGNING_FILE="$2"
      shift 2
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      echo "error: unknown option: $1" >&2
      usage >&2
      exit 2
      ;;
  esac
done

VERSION_CODE="${LUME_VERSION_CODE:-$(( $(date +%s) / 60 ))}"
GIT_SHA="$(git -C "$ROOT/.." rev-parse --short HEAD 2>/dev/null || echo dev)"
VERSION_NAME="${LUME_VERSION_NAME:-$(date +%Y%m%d.%H%M)-${GIT_SHA}}"

GRADLE_ARGS=(
  "--console=plain"
  "-Plume.versionCode=${VERSION_CODE}"
  "-Plume.versionName=${VERSION_NAME}"
)

if [[ -n "$SIGNING_FILE" ]]; then
  if [[ ! -r "$SIGNING_FILE" ]]; then
    echo "error: signing properties file not readable: $SIGNING_FILE" >&2
    exit 1
  fi
  GRADLE_ARGS+=("-Plume.signing=${SIGNING_FILE}")
fi

cd "$ROOT"

if [[ "$MODE" == "release" ]]; then
  ./gradlew "${GRADLE_ARGS[@]}" :sdk:assembleRelease :app:assembleRelease :widgets:assembleRelease
  echo "Release APKs built (${VERSION_NAME}, versionCode ${VERSION_CODE}):"
  echo "  - $ROOT/app/build/outputs/apk/release/app-release.apk"
  echo "  - $ROOT/widgets/build/outputs/apk/release/widgets-release.apk"
else
  ./gradlew "${GRADLE_ARGS[@]}" :sdk:assembleDebug :app:assembleDebug :widgets:assembleDebug
  echo "Debug APKs built (${VERSION_NAME}, versionCode ${VERSION_CODE}):"
  echo "  - $ROOT/app/build/outputs/apk/debug/app-debug.apk"
  echo "  - $ROOT/widgets/build/outputs/apk/debug/widgets-debug.apk"
fi
