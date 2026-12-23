#!/usr/bin/env bash
# Run Gradle inside android/, using host JDK + Android SDK + Gradle if present,
# or falling back to a local Podman container built from android/Dockerfile.
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
ANDROID_DIR="$REPO_ROOT/android"
IMAGE_NAME="localhost/ctrl87-android-sdk:35"
GRADLE_CACHE="${XDG_CACHE_HOME:-$HOME/.cache}/ctrl87-android-gradle"
ANDROID_USER_HOME="${XDG_CACHE_HOME:-$HOME/.cache}/ctrl87-android-home"

if command -v java >/dev/null 2>&1 \
    && [[ -n "${ANDROID_HOME:-}" ]] \
    && [[ -d "${ANDROID_HOME}/platforms/android-35" ]]; then
    cd "$ANDROID_DIR"
    if [[ -x ./gradlew ]]; then
        exec ./gradlew "$@"
    elif command -v gradle >/dev/null 2>&1; then
        exec gradle "$@"
    fi
fi

if ! command -v podman >/dev/null 2>&1; then
    echo "error: neither host Java + ANDROID_HOME (API 35) + gradle nor podman found" >&2
    exit 1
fi

if ! podman image exists "$IMAGE_NAME"; then
    echo "Building $IMAGE_NAME (one-time Android SDK 35 + Gradle 8.11.1 setup)..." >&2
    podman build -t "$IMAGE_NAME" "$ANDROID_DIR"
fi

mkdir -p "$GRADLE_CACHE" "$ANDROID_USER_HOME"
exec podman run --rm \
    -v "$ANDROID_DIR:/work:Z" \
    -v "$GRADLE_CACHE:/root/.gradle:Z" \
    -v "$ANDROID_USER_HOME:/root/.android:Z" \
    -w /work \
    "$IMAGE_NAME" \
    gradle --no-daemon "$@"
