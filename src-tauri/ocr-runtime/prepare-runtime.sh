#!/usr/bin/env bash
set -Eeuo pipefail

RUNTIME_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
SRC_TAURI_DIR="$(cd "$RUNTIME_DIR/.." && pwd)"
REPO_ROOT="$(cd "$SRC_TAURI_DIR/.." && pwd)"
BIN_DIR="$RUNTIME_DIR/bin"
MODELS_DIR="$RUNTIME_DIR/models"
CACHE_DIR="${WORDHUNTER_OCR_CACHE_DIR:-$SRC_TAURI_DIR/target/ocr-runtime-cache}"
RUNNER_MANIFEST="$SRC_TAURI_DIR/ocr-runner/Cargo.toml"

# Bundled PP-OCRv6 small multilingual set (Apache-2.0, ~52 MB total)
V6_DET_URL="https://huggingface.co/PaddlePaddle/PP-OCRv6_small_det_onnx/resolve/main/inference.onnx"
V6_DET_SHA256="d73e0058b7a8086bbd57f3d10b8bcd4ff95363f67e06e2762b5e814fe9c9410e"
V6_REC_URL="https://huggingface.co/PaddlePaddle/PP-OCRv6_small_rec_onnx/resolve/main/inference.onnx"
V6_REC_SHA256="5435fd747c9e0efe15a96d0b378d5bd157e9492ed8fd80edf08f30d02fa24634"
V6_DICT_URL="https://www.modelscope.cn/models/greatv/oar-ocr/resolve/master/ppocrv6_dict.txt"
V6_DICT_SHA256="b5f2bfe2bdd9448429e3e82b51c789775d9b42f2403d082b00662eb77e401c5d"
V6_REC_YML_URL="https://huggingface.co/PaddlePaddle/PP-OCRv6_small_rec_onnx/resolve/main/inference.yml"
V6_REC_YML_SHA256="ab078671bb49f06228eadccd34f1bb501e157f7a047095ffb943ba81512c77d1"

CYRILLIC_V6_REC_URL="https://huggingface.co/metrika-labs/PP-OCRv6_small_rec_cyrillic_onnx/resolve/main/inference.onnx"
CYRILLIC_V6_REC_SHA256="2a65cb1e61be839195045783d6d85413374232cbaa7c9713a0c163c0ebf76e53"
CYRILLIC_V6_YML_URL="https://huggingface.co/metrika-labs/PP-OCRv6_small_rec_cyrillic_onnx/resolve/main/inference.yml"
CYRILLIC_V6_YML_SHA256="37370895cba74f07da393c4f099a4f8967bb478b068cf541769ab083aae2b822"

RAPIDOCR_BASE="https://www.modelscope.cn/models/RapidAI/RapidOCR/resolve/v3.6.0"
EL_REC_URL="$RAPIDOCR_BASE/onnx/PP-OCRv5/rec/el_PP-OCRv5_rec_mobile_infer.onnx"
EL_REC_SHA256="b4368bccd557123c702b7549fee6cd1e94b581337d1c9b65310f109131542b7f"
EL_DICT_URL="$RAPIDOCR_BASE/paddle/PP-OCRv5/rec/el_PP-OCRv5_rec_mobile_infer/ppocrv5_el_dict.txt"
EL_DICT_SHA256="31defc62c0c3ad3674a82da6192226a2ba98ef4ff014a7045cb88d59f9c3de31"

LINE_ORI_URL="https://www.modelscope.cn/models/greatv/oar-ocr/resolve/master/p2o_pp-lcnet_x0_25_textline_ori.onnx"
LINE_ORI_SHA256="44fdaeabcd95861fcdf8a31f8ecebf885f72ce50dac94989603a3bc60eacde54"

OS_NAME="$(uname -s)"
ARCH_NAME="$(uname -m)"

case "$OS_NAME:$ARCH_NAME" in
  Linux:x86_64 | Linux:amd64)
    PDFIUM_ARCHIVE="pdfium-linux-x64.tgz"
    PDFIUM_URL="https://github.com/bblanchon/pdfium-binaries/releases/download/chromium%2F7920/pdfium-linux-x64.tgz"
    PDFIUM_SHA256="49ab3afbd4e6c1e284b5f2898129c8bb8a10fd785c1c5392c8c1fc70242f9ced"
    PDFIUM_LIB="libpdfium.so"
    ;;
  Linux:aarch64 | Linux:arm64)
    PDFIUM_ARCHIVE="pdfium-linux-arm64.tgz"
    PDFIUM_URL="https://github.com/bblanchon/pdfium-binaries/releases/download/chromium%2F7920/pdfium-linux-arm64.tgz"
    PDFIUM_SHA256="00551476a77fbc1a31c37573eadc9b63f1c366f65ad727539326927da083bb4d"
    PDFIUM_LIB="libpdfium.so"
    ;;
  Darwin:arm64 | Darwin:aarch64)
    PDFIUM_ARCHIVE="pdfium-mac-arm64.tgz"
    PDFIUM_URL="https://github.com/bblanchon/pdfium-binaries/releases/download/chromium%2F7920/pdfium-mac-arm64.tgz"
    PDFIUM_SHA256="c032aa59be58b0f12e41e76a8ef707e347b9841b0426446f646b2568d350ec4f"
    PDFIUM_LIB="libpdfium.dylib"
    ;;
  Darwin:x86_64)
    PDFIUM_ARCHIVE="pdfium-mac-x64.tgz"
    PDFIUM_URL="https://github.com/bblanchon/pdfium-binaries/releases/download/chromium%2F7920/pdfium-mac-x64.tgz"
    PDFIUM_SHA256="0c78b8d55a4c97e02c9bb516997253cb972739373009cf29554c959a2f6b194a"
    PDFIUM_LIB="libpdfium.dylib"
    ;;
  *)
    echo "Unsupported platform: $OS_NAME $ARCH_NAME" >&2
    exit 1
    ;;
esac

step() {
  echo ""
  echo "==> $*"
}

note() {
  echo "    $*"
}

die() {
  echo "error: $*" >&2
  exit 1
}

sha256_file() {
  local path="$1"
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$path" | awk '{print tolower($1)}'
  elif command -v shasum >/dev/null 2>&1; then
    shasum -a 256 "$path" | awk '{print tolower($1)}'
  else
    die "neither sha256sum nor shasum was found"
  fi
}

verify_sha256() {
  local path="$1"
  local expected
  expected="$(printf '%s' "$2" | tr '[:upper:]' '[:lower:]')"
  [[ -f "$path" ]] || return 1
  local actual
  actual="$(sha256_file "$path")"
  [[ "$actual" == "$expected" ]]
}

download_file() {
  local url="$1"
  local dest="$2"
  local expected
  expected="$(printf '%s' "$3" | tr '[:upper:]' '[:lower:]')"

  if verify_sha256 "$dest" "$expected"; then
    note "Using cached $(basename "$dest")"
    return 0
  fi

  note "Downloading $url"
  local part="$dest.part"
  rm -f "$part"
  if ! curl \
    --fail \
    --location \
    --retry 3 \
    --retry-all-errors \
    --show-error \
    --silent \
    --output "$part" \
    "$url"; then
    rm -f "$part"
    return 1
  fi

  if ! verify_sha256 "$part" "$expected"; then
    local actual
    actual="$(sha256_file "$part")"
    rm -f "$part"
    die "SHA-256 mismatch for $(basename "$dest") (expected $expected, got $actual)"
  fi
  mv "$part" "$dest"
}

install_model_file() {
  local name="$1"
  local url="$2"
  local sha="$3"
  local dest="$MODELS_DIR/$name"
  if verify_sha256 "$dest" "$sha"; then
    note "Verified $name"
    return 0
  fi
  local cached="$CACHE_DIR/$name"
  download_file "$url" "$cached" "$sha" || return 1
  cp -f "$cached" "$dest"
}

remove_stale_legacy_models() {
  local pattern
  for pattern in \
    "ch_PP-OCRv5_*" \
    "latin_PP-OCRv5_*" \
    "latin_dict.txt" \
    "eslav_PP-OCRv5_*" \
    "eslav_dict.txt" \
    "ch_ppocr_mobile_v2.0_cls_infer.onnx" \
    "ppocrv5_dict.txt"; do
    shopt -s nullglob
    local file
    for file in "$MODELS_DIR"/$pattern; do
      if [[ -f "$file" ]]; then
        note "Removing stale legacy v5 file: $(basename "$file")"
        rm -f "$file"
      fi
    done
    shopt -u nullglob
  done
}

prepare_models() {
  step "Preparing PP-OCRv6 small multilingual ONNX models"
  remove_stale_legacy_models

  install_model_file "pp-ocrv6_small_det.onnx" "$V6_DET_URL" "$V6_DET_SHA256"
  install_model_file "pp-ocrv6_small_rec.onnx" "$V6_REC_URL" "$V6_REC_SHA256"

  if verify_sha256 "$MODELS_DIR/ppocrv6_dict.txt" "$V6_DICT_SHA256"; then
    note "Verified ppocrv6_dict.txt"
  elif verify_sha256 "$MODELS_DIR/pp-ocrv6_small_rec.yml" "$V6_REC_YML_SHA256"; then
    note "Verified pp-ocrv6_small_rec.yml"
  else
    if ! ( install_model_file "ppocrv6_dict.txt" "$V6_DICT_URL" "$V6_DICT_SHA256" ); then
      note "ModelScope ppocrv6_dict.txt unavailable; falling back to Hugging Face inference.yml"
      install_model_file "pp-ocrv6_small_rec.yml" "$V6_REC_YML_URL" "$V6_REC_YML_SHA256"
    fi
  fi

  install_model_file "cyrillic_pp-ocrv6_small_rec.onnx" "$CYRILLIC_V6_REC_URL" "$CYRILLIC_V6_REC_SHA256"
  install_model_file "cyrillic_pp-ocrv6_small_rec.yml" "$CYRILLIC_V6_YML_URL" "$CYRILLIC_V6_YML_SHA256"
  install_model_file "el_PP-OCRv5_rec_mobile_infer.onnx" "$EL_REC_URL" "$EL_REC_SHA256"
  install_model_file "el_dict.txt" "$EL_DICT_URL" "$EL_DICT_SHA256"
  install_model_file "p2o_pp-lcnet_x0_25_textline_ori.onnx" "$LINE_ORI_URL" "$LINE_ORI_SHA256"
}

prepare_pdfium() {
  local dest="$BIN_DIR/$PDFIUM_LIB"
  if [[ -f "$dest" ]]; then
    note "$PDFIUM_LIB is already present."
    return 0
  fi

  step "Preparing PDF renderer ($PDFIUM_LIB)"
  local archive="$CACHE_DIR/$PDFIUM_ARCHIVE"
  download_file "$PDFIUM_URL" "$archive" "$PDFIUM_SHA256"
  local tmp_dir
  tmp_dir="$(mktemp -d)"
  local rc=0
  if tar -xzf "$archive" -C "$tmp_dir"; then
    local lib_path
    lib_path="$(find "$tmp_dir" -type f -name "$PDFIUM_LIB" -print -quit)"
    if [[ -n "$lib_path" ]]; then
      cp -f "$lib_path" "$dest"
    else
      rc=1
    fi
  else
    rc=1
  fi
  rm -rf "$tmp_dir"
  [[ "$rc" -eq 0 ]] || die "$PDFIUM_LIB could not be extracted from $archive"
  if [[ "$OS_NAME" == "Linux" ]] && command -v strip >/dev/null 2>&1; then
    strip --strip-unneeded "$dest" || true
  fi
}

build_runner() {
  step "Building native oar-ocr runner"
  command -v cargo >/dev/null 2>&1 || die "cargo was not found"

  local rpath_flag
  if [[ "$OS_NAME" == "Darwin" ]]; then
    rpath_flag="-C link-arg=-Wl,-rpath,@loader_path"
  else
    rpath_flag='-C link-arg=-Wl,-rpath,$ORIGIN'
  fi

  local ocr_rustflags="${RUSTFLAGS:+$RUSTFLAGS }$rpath_flag"
  (
    cd "$REPO_ROOT"
    RUSTFLAGS="$ocr_rustflags" cargo build --locked --release --manifest-path "$RUNNER_MANIFEST"
  )

  local target_dir="$SRC_TAURI_DIR/ocr-runner/target/release"
  local built_runner="$target_dir/wordhunter-paddleocr"
  [[ -x "$built_runner" ]] || die "OCR runner build did not produce $built_runner"

  # Clear previous runner/shared libs while preserving .gitkeep and pdfium.
  find "$BIN_DIR" -maxdepth 1 -type f ! -name '.gitkeep' ! -name "$PDFIUM_LIB" -delete

  cp -f "$built_runner" "$BIN_DIR/wordhunter-paddleocr"
  chmod 0755 "$BIN_DIR/wordhunter-paddleocr"

  if [[ "$OS_NAME" == "Linux" ]]; then
    local dawn_lib
    dawn_lib="$(find -L "$target_dir" -maxdepth 4 -type f -name 'libwebgpu_dawn.so' -print -quit 2>/dev/null || true)"
    if [[ -z "$dawn_lib" && -n "${ORT_LIB_LOCATION:-}" && -d "$ORT_LIB_LOCATION" ]]; then
      dawn_lib="$(find -L "$ORT_LIB_LOCATION" -type f -name 'libwebgpu_dawn.so' -print -quit 2>/dev/null || true)"
    fi
    if [[ -z "$dawn_lib" ]]; then
      local ort_cache="${ORT_CACHE_DIR:-${XDG_CACHE_HOME:-$HOME/.cache}/ort.pyke.io}"
      if [[ -d "$ort_cache/dfbin" ]]; then
        dawn_lib="$(find -L "$ort_cache/dfbin" -type f -name 'libwebgpu_dawn.so' -print -quit 2>/dev/null || true)"
      fi
    fi
    if [[ -n "$dawn_lib" ]]; then
      cp -Lf "$dawn_lib" "$BIN_DIR/libwebgpu_dawn.so"
      note "Bundled libwebgpu_dawn.so"
    else
      die "libwebgpu_dawn.so not found in $target_dir (required on Linux when webgpu is enabled)"
    fi
    if command -v strip >/dev/null 2>&1; then
      strip --strip-unneeded "$BIN_DIR/wordhunter-paddleocr" || true
      if [[ -f "$BIN_DIR/libwebgpu_dawn.so" ]]; then
        strip --strip-unneeded "$BIN_DIR/libwebgpu_dawn.so" || true
      fi
    fi
  fi
}

mkdir -p "$BIN_DIR" "$MODELS_DIR" "$CACHE_DIR"

prepare_models
prepare_pdfium
build_runner

echo ""
echo "Done: $RUNTIME_DIR"
