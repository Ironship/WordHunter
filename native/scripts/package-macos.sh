#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
NATIVE_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
REPO_ROOT="$(cd "$NATIVE_DIR/.." && pwd)"
OUTPUT_DIR="${1:-$REPO_ROOT/outputs}"

VERSION="$(sed -nE 's/^version[[:space:]]*=[[:space:]]*"([^"]+)"/\1/p' "$NATIVE_DIR/Cargo.toml" | head -n1)"
if [[ -z "$VERSION" ]]; then
  echo "Failed to parse version from native/Cargo.toml" >&2
  exit 1
fi
echo "Packaging Word Hunter $VERSION for macOS (aarch64)..."

rustup target add aarch64-apple-darwin >/dev/null 2>&1 || true
cargo build --release --target aarch64-apple-darwin --bin wordhunter-native --manifest-path "$NATIVE_DIR/Cargo.toml"

BIN="$NATIVE_DIR/target/aarch64-apple-darwin/release/wordhunter-native"
if [[ ! -f "$BIN" ]]; then
  echo "Built binary not found: $BIN" >&2
  exit 1
fi
FILE_INFO="$(file "$BIN")"
echo "Binary: $FILE_INFO"
if [[ "$FILE_INFO" != *"arm64"* ]]; then
  echo "Expected arm64 Mach-O binary, got: $FILE_INFO" >&2
  exit 1
fi

WORK_DIR="$(mktemp -d)"
cleanup() {
  rm -rf "$WORK_DIR"
}
trap cleanup EXIT

ICON_SRC="$REPO_ROOT/native/assets/icons/icon-1024.png"
ICONSET_DIR="$WORK_DIR/AppIcon.iconset"
ICNS_PATH="$WORK_DIR/AppIcon.icns"
mkdir -p "$ICONSET_DIR"
sips -z 16   16   "$ICON_SRC" --out "$ICONSET_DIR/icon_16x16.png" >/dev/null
sips -z 32   32   "$ICON_SRC" --out "$ICONSET_DIR/icon_16x16@2x.png" >/dev/null
sips -z 32   32   "$ICON_SRC" --out "$ICONSET_DIR/icon_32x32.png" >/dev/null
sips -z 64   64   "$ICON_SRC" --out "$ICONSET_DIR/icon_32x32@2x.png" >/dev/null
sips -z 128  128  "$ICON_SRC" --out "$ICONSET_DIR/icon_128x128.png" >/dev/null
sips -z 256  256  "$ICON_SRC" --out "$ICONSET_DIR/icon_128x128@2x.png" >/dev/null
sips -z 256  256  "$ICON_SRC" --out "$ICONSET_DIR/icon_256x256.png" >/dev/null
sips -z 512  512  "$ICON_SRC" --out "$ICONSET_DIR/icon_256x256@2x.png" >/dev/null
sips -z 512  512  "$ICON_SRC" --out "$ICONSET_DIR/icon_512x512.png" >/dev/null
sips -z 1024 1024 "$ICON_SRC" --out "$ICONSET_DIR/icon_512x512@2x.png" >/dev/null
iconutil -c icns "$ICONSET_DIR" -o "$ICNS_PATH"

APP_DIR="$WORK_DIR/Word Hunter.app"
mkdir -p "$APP_DIR/Contents/MacOS" "$APP_DIR/Contents/Resources"
cp "$BIN" "$APP_DIR/Contents/MacOS/wordhunter-native"
chmod 0755 "$APP_DIR/Contents/MacOS/wordhunter-native"
cp "$ICNS_PATH" "$APP_DIR/Contents/Resources/AppIcon.icns"
cp "$REPO_ROOT/LICENSE" "$APP_DIR/Contents/Resources/LICENSE"
cp "$REPO_ROOT/THIRD-PARTY-NOTICES.md" "$APP_DIR/Contents/Resources/THIRD-PARTY-NOTICES.md"

OCR_RUNTIME_SRC="$REPO_ROOT/src-tauri/ocr-runtime"
if [[ ! -d "$OCR_RUNTIME_SRC" ]]; then
  echo "Bundled OCR runtime directory not found: $OCR_RUNTIME_SRC (run src-tauri/ocr-runtime/prepare-runtime.sh first)" >&2
  exit 1
fi
OCR_RUNTIME_DST="$APP_DIR/Contents/Resources/ocr-runtime"
cp -R "$OCR_RUNTIME_SRC" "$OCR_RUNTIME_DST"
rm -f "$OCR_RUNTIME_DST"/prepare-runtime.*
for req in \
  "$OCR_RUNTIME_DST/bin/wordhunter-paddleocr" \
  "$OCR_RUNTIME_DST/bin/libpdfium.dylib" \
  "$OCR_RUNTIME_DST/models/pp-ocrv6_small_det.onnx"; do
  if [[ ! -s "$req" ]]; then
    echo "Bundled macOS OCR runtime is missing required file: $req (run src-tauri/ocr-runtime/prepare-runtime.sh first)" >&2
    exit 1
  fi
done
chmod 0755 "$OCR_RUNTIME_DST/bin/wordhunter-paddleocr"

cat > "$APP_DIR/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleIdentifier</key>
  <string>com.wordhunter.native</string>
  <key>CFBundleName</key>
  <string>Word Hunter</string>
  <key>CFBundleDisplayName</key>
  <string>Word Hunter</string>
  <key>CFBundleExecutable</key>
  <string>wordhunter-native</string>
  <key>CFBundleIconFile</key>
  <string>AppIcon</string>
  <key>CFBundlePackageType</key>
  <string>APPL</string>
  <key>CFBundleShortVersionString</key>
  <string>${VERSION}</string>
  <key>CFBundleVersion</key>
  <string>${VERSION}</string>
  <key>LSMinimumSystemVersion</key>
  <string>11.0</string>
  <key>NSHighResolutionCapable</key>
  <true/>
</dict>
</plist>
EOF

shopt -s nullglob
for macho in "$OCR_RUNTIME_DST/bin"/*.dylib "$OCR_RUNTIME_DST/bin/wordhunter-paddleocr"; do
  codesign --force --sign - "$macho"
done
shopt -u nullglob

codesign --force --deep --sign - "$APP_DIR"
codesign --verify --deep --strict "$APP_DIR"

SMOKE_DATA="$WORK_DIR/smoke-data"
SMOKE_LOG="$WORK_DIR/smoke.log"
mkdir -p "$SMOKE_DATA"
WORDHUNTER_NATIVE_DATA="$SMOKE_DATA/state.yaml" "$APP_DIR/Contents/MacOS/wordhunter-native" >"$SMOKE_LOG" 2>&1 &
APP_PID=$!
sleep 6
if ! kill -0 "$APP_PID" 2>/dev/null; then
  echo "macOS smoke launch failed! Log:" >&2
  cat "$SMOKE_LOG" >&2
  exit 1
fi
echo "Smoke launch OK (pid=$APP_PID)"
kill "$APP_PID" 2>/dev/null || true
wait "$APP_PID" 2>/dev/null || true

DMG_STAGE="$WORK_DIR/dmg-stage"
mkdir -p "$DMG_STAGE" "$OUTPUT_DIR"
cp -R "$APP_DIR" "$DMG_STAGE/"
ln -s /Applications "$DMG_STAGE/Applications"

OUT_DMG="$OUTPUT_DIR/WordHunter-${VERSION}-aarch64.dmg"
rm -f "$OUT_DMG"
hdiutil create -volname "Word Hunter" -srcfolder "$DMG_STAGE" -ov -format UDZO "$OUT_DMG"
hdiutil verify "$OUT_DMG"
ls -lh "$OUT_DMG"
