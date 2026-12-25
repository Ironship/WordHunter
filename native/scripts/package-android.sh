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

RUSTFLAGS="${RUSTFLAGS:+$RUSTFLAGS }-C link-arg=-Wl,-z,max-page-size=16384 -C link-arg=-Wl,-z,common-page-size=16384" \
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
javac -source 8 -target 8 -cp "$ANDROID_JAR" -d "$CLASSES_DIR" "$JAVA_SRC"
mapfile -t CLASS_FILES < <(find "$CLASSES_DIR" -name '*.class' | sort)
"$D8" --min-api 24 --lib "$ANDROID_JAR" --output "$DEX_DIR" "${CLASS_FILES[@]}"

DEX_FILE="$DEX_DIR/classes.dex"
ORIG_MANIFEST="$NATIVE_DIR/target/release/apk/AndroidManifest.xml"
COMPILED_MANIFEST_BIN=""
if [[ -f "$ORIG_MANIFEST" ]]; then
  MANIFEST_SRC_DIR="$WORK_DIR/manifest-src"
  mkdir -p "$MANIFEST_SRC_DIR"
  PATCHED_MANIFEST="$MANIFEST_SRC_DIR/AndroidManifest.xml"
  python3 - "$ORIG_MANIFEST" "$PATCHED_MANIFEST" <<'PY'
import re, sys
src, dst = sys.argv[1], sys.argv[2]
with open(src, "r", encoding="utf-8") as fh:
    xml_text = fh.read()
if "android:allowBackup=" not in xml_text:
    xml_text = re.sub(r"<application(\s)", r'<application android:allowBackup="false"\1', xml_text, count=1)
else:
    xml_text = re.sub(r'android:allowBackup="[^"]*"', 'android:allowBackup="false"', xml_text)
if "android.intent.action.SEND" not in xml_text:
    share_filter = (
        '            <intent-filter>\n'
        '                <action android:name="android.intent.action.SEND" />\n'
        '                <category android:name="android.intent.category.DEFAULT" />\n'
        '                <data android:mimeType="text/plain" />\n'
        '            </intent-filter>\n'
        '        </activity>'
    )
    xml_text = xml_text.replace("</activity>", share_filter, 1)
with open(dst, "w", encoding="utf-8") as fh:
    fh.write(xml_text)
PY
  MANIFEST_APK="$WORK_DIR/manifest-compiled.apk"
  COMPILED_MANIFEST_BIN="$WORK_DIR/AndroidManifest.bin.xml"
  "$AAPT" package -f -F "$MANIFEST_APK" -M "$PATCHED_MANIFEST" -I "$ANDROID_JAR" -S "$NATIVE_DIR/android-res"
  python3 -c 'import sys, zipfile; z=zipfile.ZipFile(sys.argv[1]); open(sys.argv[2],"wb").write(z.read("AndroidManifest.xml"))' "$MANIFEST_APK" "$COMPILED_MANIFEST_BIN"
  echo "Patched binary AndroidManifest.xml with android:allowBackup=false and ACTION_SEND share intent-filter"
fi

UNSIGNED_APK="$WORK_DIR/unsigned.apk"
ALIGNED_APK="$WORK_DIR/aligned.apk"

python3 - "$BUILT_APK" "$DEX_FILE" "$UNSIGNED_APK" "$COMPILED_MANIFEST_BIN" <<'PY'
import sys, zipfile
src, dex, out, manifest_bin = sys.argv[1], sys.argv[2], sys.argv[3], sys.argv[4]
with zipfile.ZipFile(src, "r") as zin, zipfile.ZipFile(out, "w", zipfile.ZIP_DEFLATED) as zout:
    for item in zin.infolist():
        name = item.filename
        if name == "classes.dex":
            continue
        if manifest_bin and name == "AndroidManifest.xml":
            continue
        if name.startswith("META-INF/") and (
            name.endswith((".SF", ".RSA", ".DSA", ".EC")) or name == "META-INF/MANIFEST.MF"
        ):
            continue
        # Preserve original compress_type (resources.arsc MUST remain ZIP_STORED for Android 11+).
        info = zipfile.ZipInfo(name, date_time=item.date_time)
        info.compress_type = item.compress_type
        info.external_attr = item.external_attr
        zout.writestr(info, zin.read(name))
    if manifest_bin:
        zout.write(manifest_bin, "AndroidManifest.xml", compress_type=zipfile.ZIP_DEFLATED)
    zout.write(dex, "classes.dex", compress_type=zipfile.ZIP_DEFLATED)
PY

"$ZIPALIGN" -f -p 4 "$UNSIGNED_APK" "$ALIGNED_APK"

mkdir -p "$OUTPUT_DIR"
OUT_APK="$OUTPUT_DIR/Word.Hunter.Pocket.release.apk"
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
echo "$BADGING" | grep -q "uses-permission: name='android.permission.POST_NOTIFICATIONS'"
echo "$BADGING" | grep -q "application-icon-"
if [[ -n "$COMPILED_MANIFEST_BIN" ]]; then
  XML_TREE="$("$AAPT" dump xmltree "$OUT_APK" AndroidManifest.xml)"
  echo "$XML_TREE" | grep -q 'allowBackup(0x01010280)=(type 0x12)0x0'
  echo "$XML_TREE" | grep -q 'android.intent.action.SEND'
  echo "Verified android:allowBackup=false and ACTION_SEND in signed APK manifest."
fi

ZIP_LIST="$(unzip -l "$OUT_APK")"
echo "$ZIP_LIST" | grep -q "classes.dex"
echo "$ZIP_LIST" | grep -q "lib/arm64-v8a/libwordhunter_native.so"
echo "$ZIP_LIST" | grep -q "lib/arm64-v8a/libc++_shared.so"

if [[ ! -x "$NDK_BIN/llvm-readelf" ]]; then
  echo "NDK llvm-readelf not found at $NDK_BIN/llvm-readelf" >&2
  exit 1
fi
unzip -q -o "$OUT_APK" "lib/arm64-v8a/libwordhunter_native.so" -d "$WORK_DIR"
SO_PATH="$WORK_DIR/lib/arm64-v8a/libwordhunter_native.so"
LOAD_SEGMENTS="$("$NDK_BIN/llvm-readelf" -lW "$SO_PATH" | awk '$1 == "LOAD"')"
if [[ -z "$LOAD_SEGMENTS" ]]; then
  echo "Failed to read ELF LOAD segments from $SO_PATH" >&2
  exit 1
fi
echo "$LOAD_SEGMENTS"
python3 - "$LOAD_SEGMENTS" <<'PY'
import sys

lines = [line.strip() for line in sys.argv[1].splitlines() if line.strip()]
if not lines:
    sys.exit("No ELF LOAD segments found in libwordhunter_native.so")
bad = []
for line in lines:
    align_str = line.split()[-1]
    try:
        align = int(align_str, 16)
    except ValueError:
        bad.append(line)
        continue
    if align < 0x4000 or (align % 0x4000) != 0:
        bad.append(line)
if bad:
    sys.stderr.write(
        "ELF LOAD segment(s) in libwordhunter_native.so do not have 16 KB (0x4000) alignment:\n"
    )
    for line in bad:
        sys.stderr.write(f"  {line}\n")
    sys.exit(1)
PY
echo "Verified 16 KB (0x4000) ELF LOAD segment alignment on libwordhunter_native.so."

ls -lh "$OUT_APK"
