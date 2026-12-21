#!/usr/bin/env bash
set -euo pipefail

# Validate the Snap recipe input and built .snap artifact.
# Usage:
#   validate-snap.sh --verify-source
#   validate-snap.sh --test <path-to-snap>

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

verify_source() {
  local version asset_name expected actual
  version="$(sed -nE "s/^version: '([^']+)'$/\1/p" snap/snapcraft.yaml)"
  test -n "$version"
  grep -Fq "/WordHunter${version}/word-hunter_${version}_amd64.deb" snap/snapcraft.yaml

  asset_name="word-hunter_${version}_amd64.deb"
  # The first part in snapcraft.yaml is the Word Hunter DEB; later parts pin their own sources.
  expected="$(sed -nE 's/^    source-checksum: sha256\/([0-9a-f]{64})$/sha256:\1/p' snap/snapcraft.yaml | head -n 1)"
  test -n "$expected"

  actual="$(curl --fail --location --retry 3 \
    --header 'Accept: application/vnd.github+json' \
    --header "Authorization: Bearer ${GITHUB_TOKEN}" \
    "https://api.github.com/repos/Ironship/WordHunter/releases/tags/WordHunter${version}" \
    | node -e 'let input=""; process.stdin.on("data", c => input += c); process.stdin.on("end", () => { const asset = JSON.parse(input).assets.find(i => i.name === process.argv[1]); if (!asset?.digest) process.exit(1); process.stdout.write(asset.digest); });' "$asset_name")"
  test "$actual" = "$expected"
  echo "Verified Snap source checksum for ${asset_name}: ${actual}"
}

test_snap() {
  local snap_path="$1"
  local app_version actual_version
  app_version="$(sed -nE "s/^version: '([^']+)'$/\1/p" snap/snapcraft.yaml)"
  test -f "$snap_path"

  SNAP_UNPACK_ROOT="${RUNNER_TEMP:-/tmp}/word-hunter-snap-root"
  rm -rf "$SNAP_UNPACK_ROOT"
  trap 'rm -rf "${SNAP_UNPACK_ROOT:-}"' EXIT
  unsquashfs -no-progress -d "$SNAP_UNPACK_ROOT" "$snap_path"

  test -x "$SNAP_UNPACK_ROOT/usr/bin/wordhunter-native"
  test -x "$SNAP_UNPACK_ROOT/usr/bin/dbus-run-session"
  test -r "$SNAP_UNPACK_ROOT/usr/share/dbus-1/session.conf"
  test -f "$SNAP_UNPACK_ROOT/usr/share/applications/word-hunter.desktop"
  test -f "$SNAP_UNPACK_ROOT/usr/share/icons/hicolor/256x256/apps/com.wordhunter.app.png"
  test -f "$SNAP_UNPACK_ROOT/usr/share/metainfo/com.wordhunter.app.metainfo.xml"
  test -f "$SNAP_UNPACK_ROOT/snap/manifest.yaml"
  test -f "$SNAP_UNPACK_ROOT/snap/snapcraft.yaml"
  test -x "$SNAP_UNPACK_ROOT/snap/command-chain/gpu-2404-wrapper"
  test -x "$SNAP_UNPACK_ROOT/snap/command-chain/desktop-launch"
  test -x "$SNAP_UNPACK_ROOT/usr/bin/yt-dlp"
  test -f "$SNAP_UNPACK_ROOT/usr/lib/word-hunter/yt-dlp/yt_dlp/__main__.py"
  test ! -e "$SNAP_UNPACK_ROOT/usr/lib/x86_64-linux-gnu/libEGL_mesa.so.0.0.0"
  test ! -e "$SNAP_UNPACK_ROOT/usr/lib/x86_64-linux-gnu/dri/swrast_dri.so"

  grep -Fx 'Exec=word-hunter' "$SNAP_UNPACK_ROOT/usr/share/applications/word-hunter.desktop"
  grep -Fx 'Icon=${SNAP}/usr/share/icons/hicolor/256x256/apps/com.wordhunter.app.png' \
    "$SNAP_UNPACK_ROOT/usr/share/applications/word-hunter.desktop"
  grep -Fq '<launchable type="desktop-id">word-hunter.desktop</launchable>' \
    "$SNAP_UNPACK_ROOT/usr/share/metainfo/com.wordhunter.app.metainfo.xml"
  grep -Fq '<binary>wordhunter-native</binary>' \
    "$SNAP_UNPACK_ROOT/usr/share/metainfo/com.wordhunter.app.metainfo.xml"
  grep -Fx 'name: word-hunter' "$SNAP_UNPACK_ROOT/meta/snap.yaml"
  actual_version="$(sed -nE "s/^version: ['\"]?([^'\"]+)['\"]?$/\1/p" "$SNAP_UNPACK_ROOT/meta/snap.yaml")"
  test "$actual_version" = "$app_version"
  grep -Fx 'base: core24' "$SNAP_UNPACK_ROOT/meta/snap.yaml"
  grep -Fx 'confinement: strict' "$SNAP_UNPACK_ROOT/meta/snap.yaml"
  grep -Fq 'default-provider: gnome-46-2404' "$SNAP_UNPACK_ROOT/meta/snap.yaml"
  grep -Fq 'default-provider: mesa-2404' "$SNAP_UNPACK_ROOT/meta/snap.yaml"
  grep -Fq 'snap/command-chain/gpu-2404-wrapper' "$SNAP_UNPACK_ROOT/meta/snap.yaml"

  sudo snap install --dangerous "$snap_path"
  snap list word-hunter
  snap connections word-hunter
  snap run --shell word-hunter -c '"$SNAP/usr/bin/yt-dlp" --version'

  # GitHub-hosted runners live in hosted-compute-agent.service, so enter the
  # confined environment before starting the private D-Bus session.
  "$SCRIPT_DIR/smoke-gui.sh" --seconds 20 -- \
    snap run --shell word-hunter -c '
      set -Eeuo pipefail
      session_config="$SNAP_USER_DATA/dbus-session-ci.conf"
      sed \
        -e "/<standard_session_servicedirs/d" \
        -e "/<include/d" \
        -e "/<\/busconfig>/i\  <apparmor mode=\"disabled\"/>" \
        "$SNAP/usr/share/dbus-1/session.conf" >"$session_config"
      test -s "$session_config"
      ! grep -Fq "/etc/dbus-1" "$session_config"
      ! grep -Fq "<standard_session_servicedirs" "$session_config"
      ! grep -Fq "<include" "$session_config"
      grep -Fq "<apparmor mode=\"disabled\"/>" "$session_config"
      exec "$SNAP/usr/bin/dbus-run-session" --config-file="$session_config" -- "$SNAP/usr/bin/wordhunter-native"
    '
}

case "${1:-}" in
  --verify-source) verify_source ;;
  --test)
    if [[ -z "${2:-}" ]]; then
      echo "Usage: validate-snap.sh --test <path-to-snap>" >&2
      exit 2
    fi
    test_snap "$2"
    ;;
  *)
    echo "Usage: validate-snap.sh --verify-source | --test <path-to-snap>" >&2
    exit 2
    ;;
esac
