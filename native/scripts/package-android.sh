#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
NATIVE_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
REPO_ROOT="$(cd "$NATIVE_DIR/.." && pwd)"
OUTPUT_DIR="${1:-$REPO_ROOT/outputs}"

SDK_ROOT="${ANDROID_SDK_ROOT:-${ANDROID_HOME:-}}"
NDK_HOME_DIR="${ANDROID_NDK_HOME:-${NDK_HOME:-}}"

for var_name in SDK_ROOT NDK_HOME_DIR WH_ANDROID_KEYSTORE WH_ANDROID_KEY_ALIAS WH_ANDROID_KEYSTORE_PASSWORD WH_ANDROID_KEY_PASSWORD; do
  if [[ -z "${!var_name:-}" ]]; then
    echo "Missing required environment variable: $var_name" >&2
    exit 1
  fi
done

if [[ ! -f "$WH_ANDROID_KEYSTORE" ]]; then
  echo "Keystore file not found: $WH_ANDROID_KEYSTORE" >&2
  exit 1
fi

export ANDROID_SDK_ROOT="$SDK_ROOT"
export ANDROID_HOME="$SDK_ROOT"
export ANDROID_NDK_HOME="$NDK_HOME_DIR"
export NDK_HOME="$NDK_HOME_DIR"

VERSION="$(sed -nE 's/^version[[:space:]]*=[[:space:]]*"([^"]+)"/\1/p' "$NATIVE_DIR/Cargo.toml" | head -n1)"
if [[ -z "$VERSION" ]]; then
  echo "Failed to parse version from native/Cargo.toml" >&2
  exit 1
fi
echo "Packaging Word Hunter Native $VERSION for Android (arm64-v8a)..."

NDK_BIN="$ANDROID_NDK_HOME/toolchains/llvm/prebuilt/linux-x86_64/bin"
if [[ ! -x "$NDK_BIN/aarch64-linux-android24-clang" ]]; then
  echo "NDK clang not found at $NDK_BIN/aarch64-linux-android24-clang" >&2
  exit 1
fi
export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="$NDK_BIN/aarch64-linux-android24-clang"
export CC_aarch64_linux_android="$NDK_BIN/aarch64-linux-android24-clang"
export CXX_aarch64_linux_android="$NDK_BIN/aarch64-linux-android24-clang++"
export AR_aarch64_linux_android="$NDK_BIN/llvm-ar"

ANDROID_JAR="$ANDROID_SDK_ROOT/platforms/android-35/android.jar"
BUILD_TOOLS_DIR="$ANDROID_SDK_ROOT/build-tools/35.0.0"
if [[ ! -f "$ANDROID_JAR" ]]; then
  echo "android.jar not found at $ANDROID_JAR" >&2
  exit 1
fi
if [[ ! -d "$BUILD_TOOLS_DIR" ]]; then
  BUILD_TOOLS_DIR="$(find "$ANDROID_SDK_ROOT/build-tools" -mindepth 1 -maxdepth 1 -type d | sort -V | tail -n1)"
fi
D8="$BUILD_TOOLS_DIR/d8"
ZIPALIGN="$BUILD_TOOLS_DIR/zipalign"
APKSIGNER="$BUILD_TOOLS_DIR/apksigner"
AAPT="$BUILD_TOOLS_DIR/aapt"

WORK_DIR="$(mktemp -d)"
cleanup() {
  rm -rf "$WORK_DIR"
}
trap cleanup EXIT

TMP_KS="$WORK_DIR/tmp-build.jks"
keytool -genkeypair -noprompt \
  -keystore "$TMP_KS" \
  -alias tmp \
  -storepass android \
  -keypass android \
  -dname "CN=Build" \
  -keyalg RSA \
  -keysize 2048 \
  -validity 1 >/dev/null 2>&1

CARGO_APK_RELEASE_KEYSTORE="$TMP_KS" \
CARGO_APK_RELEASE_KEYSTORE_PASSWORD="android" \
  cargo apk build --release --lib --manifest-path "$NATIVE_DIR/Cargo.toml"

BUILT_APK="$NATIVE_DIR/target/release/apk/wordhunter-native.apk"
if [[ ! -f "$BUILT_APK" ]]; then
  echo "cargo-apk output not found: $BUILT_APK" >&2
  exit 1
fi

CLASSES_DIR="$WORK_DIR/classes"
DEX_DIR="$WORK_DIR/dex"
mkdir -p "$CLASSES_DIR" "$DEX_DIR"
JAVA_SRC="$NATIVE_DIR/android-picker/src/com/wordhunter/app/MainActivity.java"
javac -cp "$ANDROID_JAR" -d "$CLASSES_DIR" "$JAVA_SRC"
mapfile -t CLASS_FILES < <(find "$CLASSES_DIR" -name '*.class' | sort)
"$D8" --min-api 24 --lib "$ANDROID_JAR" --output "$DEX_DIR" "${CLASS_FILES[@]}"

DEX_FILE="$DEX_DIR/classes.dex"
UNSIGNED_APK="$WORK_DIR/unsigned.apk"
ALIGNED_APK="$WORK_DIR/aligned.apk"

python3 - "$BUILT_APK" "$DEX_FILE" "$UNSIGNED_APK" <<'PY'
import sys, zipfile
src, dex, out = sys.argv[1], sys.argv[2], sys.argv[3]
with zipfile.ZipFile(src, "r") as zin, zipfile.ZipFile(out, "w", zipfile.ZIP_DEFLATED) as zout:
    for item in zin.infolist():
        name = item.filename
        if name == "classes.dex":
            continue
        if name.startswith("META-INF/") and (
            name.endswith((".SF", ".RSA", ".DSA", ".EC")) or name == "META-INF/MANIFEST.MF"
        ):
            continue
        zout.writestr(item, zin.read(name))
    zout.write(dex, "classes.dex")
PY

"$ZIPALIGN" -f -p 4 "$UNSIGNED_APK" "$ALIGNED_APK"

mkdir -p "$OUTPUT_DIR"
OUT_APK="$OUTPUT_DIR/Word.Hunter.Native.Pocket.apk"
rm -f "$OUT_APK"

"$APKSIGNER" sign \
  --ks "$WH_ANDROID_KEYSTORE" \
  --ks-key-alias "$WH_ANDROID_KEY_ALIAS" \
  --ks-pass "pass:$WH_ANDROID_KEYSTORE_PASSWORD" \
  --key-pass "pass:$WH_ANDROID_KEY_PASSWORD" \
  --out "$OUT_APK" \
  "$ALIGNED_APK"

VERIFY_OUT="$("$APKSIGNER" verify --verbose --print-certs "$OUT_APK")"
echo "$VERIFY_OUT"
if [[ -n "${WH_ANDROID_EXPECTED_CERT_SHA256:-}" ]]; then
  EXPECTED_NORM="$(echo "$WH_ANDROID_EXPECTED_CERT_SHA256" | tr -d ':' | tr '[:upper:]' '[:lower:]')"
  ACTUAL_LINE="$(echo "$VERIFY_OUT" | grep -i "SHA-256 digest:" | head -n1 || true)"
  ACTUAL_NORM="$(echo "$ACTUAL_LINE" | sed -E 's/.*SHA-256 digest:[[:space:]]*//' | tr -d ':' | tr '[:upper:]' '[:lower:]')"
  if [[ "$ACTUAL_NORM" != "$EXPECTED_NORM" ]]; then
    echo "APK cert SHA-256 mismatch: expected $EXPECTED_NORM, got $ACTUAL_NORM" >&2
    exit 1
  fi
  echo "Verified signing certificate SHA-256 matches expected keystore."
fi

BADGING="$("$AAPT" dump badging "$OUT_APK")"
echo "$BADGING" | head -n 30
echo "$BADGING" | grep -q "package: name='com.wordhunter.native'"
echo "$BADGING" | grep -q "versionName='${VERSION}'"
echo "$BADGING" | grep -q "uses-permission: name='android.permission.INTERNET'"
echo "$BADGING" | grep -q "application-icon-"

ZIP_LIST="$(unzip -l "$OUT_APK")"
echo "$ZIP_LIST" | grep -q "classes.dex"
echo "$ZIP_LIST" | grep -q "lib/arm64-v8a/libwordhunter_native.so"

ls -lh "$OUT_APK"
