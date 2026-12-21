#!/usr/bin/env bash
set -euo pipefail

# Evaluate, build, validate metadata, and smoke-test packaging/nix/package.nix.

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

case "${NIX_PATH:-}" in
  *"${NIXPKGS_COMMIT}"*) ;;
  *)
    echo "NIX_PATH does not contain pinned nixpkgs revision ${NIXPKGS_COMMIT}: ${NIX_PATH:-<unset>}" >&2
    exit 1
    ;;
esac

nix-instantiate --parse packaging/nix/package.nix >/dev/null
metadata="$(nix-instantiate --eval --strict --json -E '
  let
    pkgs = import <nixpkgs> { };
    package = pkgs.callPackage ./packaging/nix/package.nix { };
  in
  {
    inherit (package) pname version;
    binaryNativeCode = builtins.elem pkgs.lib.sourceTypes.binaryNativeCode package.meta.sourceProvenance;
    license = package.meta.license.spdxId;
    mainProgram = package.meta.mainProgram;
    platformSupported = builtins.elem builtins.currentSystem package.meta.platforms;
  }
')"
export WH_APP_VERSION
WH_APP_VERSION="$(sed -nE 's/^  version = "([^"]+)";$/\1/p' packaging/nix/package.nix)"
test -n "$WH_APP_VERSION"
printf '%s\n' "$metadata" | jq .
printf '%s\n' "$metadata" | jq -e '
  .pname == "wordhunter" and
  .version == $ENV.WH_APP_VERSION and
  .binaryNativeCode == true and
  .license == "AGPL-3.0-or-later" and
  .mainProgram == "wordhunter" and
  .platformSupported == true
' >/dev/null

package_path="$(nix-build --no-out-link -E '(import <nixpkgs> { }).callPackage ./packaging/nix/package.nix { }')"
contents_path="$(nix-build --no-out-link -E '((import <nixpkgs> { }).callPackage ./packaging/nix/package.nix { }).appimageContents')"
test -x "${contents_path}/usr/bin/wordhunter-native"

desktop="${package_path}/share/applications/com.wordhunter.app.desktop"
metainfo="${package_path}/share/metainfo/com.wordhunter.app.metainfo.xml"
test -x "${package_path}/bin/wordhunter"
test -f "${package_path}/share/icons/hicolor/256x256/apps/com.wordhunter.app.png"
desktop-file-validate "$desktop"
appstreamcli validate --no-net "$metainfo"
grep -Fxq 'Exec=wordhunter' "$desktop"
grep -Fq '<launchable type="desktop-id">com.wordhunter.app.desktop</launchable>' "$metainfo"
grep -Fq '<binary>wordhunter</binary>' "$metainfo"

home="${RUNNER_TEMP:-/tmp}/wordhunter-nix-home"
runtime="${RUNNER_TEMP:-/tmp}/wordhunter-nix-runtime"
mkdir -p "$home" "$runtime"
chmod 700 "$runtime"

# Ubuntu 24.04 lacks NixOS's /run/opengl-driver and blocks unprivileged user
# namespaces needed by bubblewrap; temporarily provide both and restore on exit.
userns_setting="kernel.apparmor_restrict_unprivileged_userns"
userns_original=""
created_opengl_driver=0

cleanup() {
  if [[ "$created_opengl_driver" -eq 1 ]]; then
    sudo rm -f /run/opengl-driver || true
  fi
  if [[ -n "$userns_original" ]]; then
    sudo sysctl -w "${userns_setting}=${userns_original}" >/dev/null || true
  fi
}
trap cleanup EXIT

if [[ ! -e /run/opengl-driver ]]; then
  mesa_path="$(nix-build --no-out-link -E '(import <nixpkgs> { }).mesa')"
  sudo ln -sfn "$mesa_path" /run/opengl-driver
  created_opengl_driver=1
fi

if userns_original="$(sysctl -n "$userns_setting" 2>/dev/null)"; then
  if [[ "$userns_original" != 0 ]]; then
    sudo sysctl -w "${userns_setting}=0"
  fi
else
  userns_original=""
fi

"$SCRIPT_DIR/smoke-gui.sh" --seconds 20 -- \
  dbus-run-session -- env \
    HOME="$home" \
    XDG_CONFIG_HOME="${home}/.config" \
    XDG_DATA_HOME="${home}/.local/share" \
    XDG_RUNTIME_DIR="$runtime" \
    LIBGL_DRIVERS_PATH="/run/opengl-driver/lib/dri" \
    __EGL_VENDOR_LIBRARY_DIRS="/run/opengl-driver/share/glvnd/egl_vendor.d" \
    "${package_path}/bin/wordhunter"
