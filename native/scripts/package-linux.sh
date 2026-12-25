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
DEB_VERSION="$(printf '%s' "$VERSION" | sed -E 's/-(alpha|beta|rc)\./~\1./')"
echo "Packaging Word Hunter $VERSION (deb $DEB_VERSION) for Linux (x86_64)..."

cargo build --release --bin wordhunter-native --manifest-path "$NATIVE_DIR/Cargo.toml"

BIN="$NATIVE_DIR/target/release/wordhunter-native"
if [[ ! -f "$BIN" ]]; then
  echo "Built binary not found: $BIN" >&2
  exit 1
fi

echo "Checking dynamic libraries..."
LDD_OUT="$(ldd "$BIN")"
echo "$LDD_OUT"
if echo "$LDD_OUT" | grep -q "not found"; then
  echo "Binary has unresolved shared library dependencies!" >&2
  exit 1
fi

WORK_DIR="$(mktemp -d)"
cleanup() {
  rm -rf "$WORK_DIR"
}
trap cleanup EXIT

mkdir -p "$OUTPUT_DIR"

DESKTOP_FILE="$WORK_DIR/com.wordhunter.app.desktop"
cat > "$DESKTOP_FILE" <<'EOF'
[Desktop Entry]
Name=Word Hunter
Comment=Read, look up, and learn vocabulary in context
Exec=wordhunter-native
Icon=com.wordhunter.app
Type=Application
Categories=Education;Languages;
Terminal=false
StartupNotify=true
StartupWMClass=Word Hunter
EOF
desktop-file-validate "$DESKTOP_FILE"

METAINFO_FILE="$WORK_DIR/com.wordhunter.app.metainfo.xml"
sed 's|<binary>word-hunter-rustified</binary>|<binary>wordhunter-native</binary>|' \
  "$REPO_ROOT/packaging/linux/com.wordhunter.app.metainfo.xml" > "$METAINFO_FILE"

OCR_RUNTIME_SRC="$REPO_ROOT/src-tauri/ocr-runtime"
if [[ ! -d "$OCR_RUNTIME_SRC" ]]; then
  echo "Bundled OCR runtime directory not found: $OCR_RUNTIME_SRC (run src-tauri/ocr-runtime/prepare-runtime.sh first)" >&2
  exit 1
fi
for req in \
  "$OCR_RUNTIME_SRC/bin/wordhunter-paddleocr" \
  "$OCR_RUNTIME_SRC/bin/libpdfium.so" \
  "$OCR_RUNTIME_SRC/bin/libwebgpu_dawn.so" \
  "$OCR_RUNTIME_SRC/models/pp-ocrv6_small_det.onnx"; do
  if [[ ! -s "$req" ]]; then
    echo "Bundled Linux OCR runtime is missing required file: $req (run src-tauri/ocr-runtime/prepare-runtime.sh first)" >&2
    exit 1
  fi
done
if ldd "$OCR_RUNTIME_SRC/bin/wordhunter-paddleocr" | grep -q "not found"; then
  echo "Bundled Linux OCR runner has unresolved shared library dependencies!" >&2
  ldd "$OCR_RUNTIME_SRC/bin/wordhunter-paddleocr" >&2
  exit 1
fi

# --- .deb package ---
DEB_ROOT="$WORK_DIR/deb-root"
mkdir -p "$DEB_ROOT/DEBIAN" \
  "$DEB_ROOT/usr/bin" \
  "$DEB_ROOT/usr/share/applications" \
  "$DEB_ROOT/usr/share/metainfo" \
  "$DEB_ROOT/usr/share/doc/word-hunter"

install -m 0755 "$BIN" "$DEB_ROOT/usr/bin/wordhunter-native"
mkdir -p "$DEB_ROOT/usr/lib/wordhunter-native"
cp -r "$OCR_RUNTIME_SRC" "$DEB_ROOT/usr/lib/wordhunter-native/ocr-runtime"
rm -f "$DEB_ROOT/usr/lib/wordhunter-native/ocr-runtime"/prepare-runtime.*
chmod 0755 "$DEB_ROOT/usr/lib/wordhunter-native/ocr-runtime/bin/wordhunter-paddleocr"
install -m 0644 "$DESKTOP_FILE" "$DEB_ROOT/usr/share/applications/com.wordhunter.app.desktop"
install -m 0644 "$METAINFO_FILE" "$DEB_ROOT/usr/share/metainfo/com.wordhunter.app.metainfo.xml"

for sz in 32 48 64 128 256; do
  icon_dir="$DEB_ROOT/usr/share/icons/hicolor/${sz}x${sz}/apps"
  mkdir -p "$icon_dir"
  install -m 0644 "$REPO_ROOT/native/assets/icons/icon-${sz}.png" "$icon_dir/com.wordhunter.app.png"
done

install -m 0644 "$REPO_ROOT/packaging/linux/debian-copyright" "$DEB_ROOT/usr/share/doc/word-hunter/copyright"
install -m 0644 "$REPO_ROOT/LICENSE" "$DEB_ROOT/usr/share/doc/word-hunter/LICENSE"
install -m 0644 "$REPO_ROOT/THIRD-PARTY-NOTICES.md" "$DEB_ROOT/usr/share/doc/word-hunter/THIRD-PARTY-NOTICES.md"

INSTALLED_SIZE="$(du -sk "$DEB_ROOT/usr" | awk '{print $1}')"
cat > "$DEB_ROOT/DEBIAN/control" <<EOF
Package: word-hunter
Version: ${DEB_VERSION}
Section: education
Priority: optional
Architecture: amd64
Maintainer: Word Hunter maintainers <maintainers@wordhunter.app>
Depends: libc6, libgcc-s1, libstdc++6, libasound2t64 | libasound2, libxkbcommon0, libxkbcommon-x11-0, libx11-6, libxcb1, libxcursor1, libxi6, libxrandr2, libwayland-client0, libwayland-cursor0, libwayland-egl1, libgl1, libfontconfig1
Installed-Size: ${INSTALLED_SIZE}
Homepage: https://github.com/Ironship/WordHunter
Description: Word Hunter — local-first reader and vocabulary trainer
 Read books and articles, look up words in context, and review vocabulary
 with spaced repetition in a standalone native Rust/egui desktop client.
EOF

DEB_OUT="$OUTPUT_DIR/word-hunter_${VERSION}_amd64.deb"
rm -f "$DEB_OUT"
dpkg-deb --root-owner-group --build "$DEB_ROOT" "$DEB_OUT"
ls -lh "$DEB_OUT"

# --- AppImage package ---
APPIMAGETOOL_URL="https://github.com/AppImage/appimagetool/releases/download/1.9.1/appimagetool-x86_64.AppImage"
APPIMAGETOOL_SHA256="ed4ce84f0d9caff66f50bcca6ff6f35aae54ce8135408b3fa33abfc3cb384eb0"
APPIMAGETOOL="$WORK_DIR/appimagetool-x86_64.AppImage"

curl -fsSL "$APPIMAGETOOL_URL" -o "$APPIMAGETOOL"
ACTUAL_SHA="$(sha256sum "$APPIMAGETOOL" | awk '{print $1}')"
if [[ "$ACTUAL_SHA" != "$APPIMAGETOOL_SHA256" ]]; then
  echo "appimagetool SHA-256 mismatch: expected $APPIMAGETOOL_SHA256, got $ACTUAL_SHA" >&2
  exit 1
fi
chmod 0755 "$APPIMAGETOOL"

APPDIR="$WORK_DIR/WordHunter.AppDir"
mkdir -p "$APPDIR/usr/bin" \
  "$APPDIR/usr/share/applications" \
  "$APPDIR/usr/share/metainfo" \
  "$APPDIR/usr/share/icons/hicolor/256x256/apps" \
  "$APPDIR/usr/share/doc/word-hunter"

install -m 0755 "$BIN" "$APPDIR/usr/bin/wordhunter-native"
mkdir -p "$APPDIR/usr/lib/wordhunter-native"
cp -r "$OCR_RUNTIME_SRC" "$APPDIR/usr/lib/wordhunter-native/ocr-runtime"
rm -f "$APPDIR/usr/lib/wordhunter-native/ocr-runtime"/prepare-runtime.*
chmod 0755 "$APPDIR/usr/lib/wordhunter-native/ocr-runtime/bin/wordhunter-paddleocr"
install -m 0644 "$DESKTOP_FILE" "$APPDIR/com.wordhunter.app.desktop"
install -m 0644 "$DESKTOP_FILE" "$APPDIR/usr/share/applications/com.wordhunter.app.desktop"
install -m 0644 "$METAINFO_FILE" "$APPDIR/usr/share/metainfo/com.wordhunter.app.metainfo.xml"
install -m 0644 "$REPO_ROOT/native/assets/icons/icon-256.png" "$APPDIR/com.wordhunter.app.png"
install -m 0644 "$REPO_ROOT/native/assets/icons/icon-256.png" "$APPDIR/.DirIcon"
install -m 0644 "$REPO_ROOT/native/assets/icons/icon-256.png" "$APPDIR/usr/share/icons/hicolor/256x256/apps/com.wordhunter.app.png"
install -m 0644 "$REPO_ROOT/LICENSE" "$APPDIR/usr/share/doc/word-hunter/LICENSE"
install -m 0644 "$REPO_ROOT/THIRD-PARTY-NOTICES.md" "$APPDIR/usr/share/doc/word-hunter/THIRD-PARTY-NOTICES.md"

cat > "$APPDIR/AppRun" <<'EOF'
#!/bin/sh
HERE="$(dirname "$(readlink -f "${0}")")"
exec "$HERE/usr/bin/wordhunter-native" "$@"
EOF
chmod 0755 "$APPDIR/AppRun"
chmod -R u+rwX,go+rX,go-w "$APPDIR"

APPIMAGE_OUT="$OUTPUT_DIR/WordHunter-${VERSION}-x86_64.AppImage"
rm -f "$APPIMAGE_OUT"
APPIMAGE_EXTRACT_AND_RUN=1 ARCH=x86_64 "$APPIMAGETOOL" --no-appstream "$APPDIR" "$APPIMAGE_OUT"
chmod 0755 "$APPIMAGE_OUT"
ls -lh "$APPIMAGE_OUT"
