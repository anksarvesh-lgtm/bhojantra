#!/usr/bin/env bash
set -euo pipefail

# One-command Android native library + 4-flavor APK builder for BHOJANTRA.
# Outputs: dist/BHOJANTRA-{Founder,Staff,Attendance,Kitchen}-debug.apk

REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
ANDROID_HOME="${ANDROID_HOME:-$HOME/Library/Android/sdk}"
NDK_VER="${NDK_VER:-26.1.10909125}"
NDK_HOME="${NDK_HOME:-$ANDROID_HOME/ndk/$NDK_VER}"

if [ "$(uname -s)" = "Darwin" ]; then
  HOST_TAG="darwin-x86_64"
else
  HOST_TAG="linux-x86_64"
fi
TOOLCHAIN="$NDK_HOME/toolchains/llvm/prebuilt/$HOST_TAG/bin"

export ANDROID_HOME
export ANDROID_SDK_ROOT="$ANDROID_HOME"
export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="$TOOLCHAIN/aarch64-linux-android26-clang"
export CARGO_TARGET_X86_64_LINUX_ANDROID_LINKER="$TOOLCHAIN/x86_64-linux-android26-clang"
export CC_aarch64_linux_android="$TOOLCHAIN/aarch64-linux-android26-clang"
export CC_x86_64_linux_android="$TOOLCHAIN/x86_64-linux-android26-clang"
export AR_aarch64_linux_android="$TOOLCHAIN/llvm-ar"
export AR_x86_64_linux_android="$TOOLCHAIN/llvm-ar"

cd "$REPO_ROOT"
cargo build --release -p bhojantra-android --target aarch64-linux-android
cargo build --release -p bhojantra-android --target x86_64-linux-android

JNILIBS="$REPO_ROOT/apps/android/app/src/main/jniLibs"
rm -rf "$JNILIBS"
mkdir -p "$JNILIBS/arm64-v8a" "$JNILIBS/x86_64" "$REPO_ROOT/dist"
cp "$REPO_ROOT/target/aarch64-linux-android/release/libbhojantra_android.so" "$JNILIBS/arm64-v8a/"
cp "$REPO_ROOT/target/x86_64-linux-android/release/libbhojantra_android.so" "$JNILIBS/x86_64/"

cd "$REPO_ROOT/apps/android"
if [ -z "${JAVA_HOME:-}" ] && command -v java >/dev/null 2>&1; then
  JAVA_HOME="$(dirname "$(dirname "$(readlink -f "$(which java)")")")"
  export JAVA_HOME
fi
gradle --no-daemon assembleFounderDebug assembleStaffDebug assembleAttendanceDebug assembleKitchenDebug

cp app/build/outputs/apk/founder/debug/app-founder-debug.apk "$REPO_ROOT/dist/BHOJANTRA-Founder-debug.apk"
cp app/build/outputs/apk/staff/debug/app-staff-debug.apk "$REPO_ROOT/dist/BHOJANTRA-Staff-debug.apk"
cp app/build/outputs/apk/attendance/debug/app-attendance-debug.apk "$REPO_ROOT/dist/BHOJANTRA-Attendance-debug.apk"
cp app/build/outputs/apk/kitchen/debug/app-kitchen-debug.apk "$REPO_ROOT/dist/BHOJANTRA-Kitchen-debug.apk"

ls -lh "$REPO_ROOT/dist/"BHOJANTRA-*.apk
