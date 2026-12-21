#!/usr/bin/env bash
set -euo pipefail

# Build, inspect, install, smoke-test, and remove the AUR wordhunter-bin package
# inside an Arch Linux base-devel container.

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
BUILD_DIR="${AUR_BUILD_DIR:-/tmp/wordhunter-aur-build}"

cleanup() {
  if pacman -Q wordhunter-bin >/dev/null 2>&1; then
    pacman -Rns --noconfirm wordhunter-bin || true
  fi
  test ! -e /usr/bin/wordhunter
  test ! -e /usr/share/applications/com.wordhunter.app.desktop
  test ! -e /opt/wordhunter
}
trap cleanup EXIT

version="$(sed -n 's/^pkgver=//p' packaging/aur/PKGBUILD | head -1)"
test -n "$version"

useradd --create-home --shell /bin/bash aur-builder
printf '%s\n' 'aur-builder ALL=(ALL:ALL) NOPASSWD: /usr/bin/pacman' > /etc/sudoers.d/aur-builder
chmod 440 /etc/sudoers.d/aur-builder

install -d -o aur-builder -g aur-builder "$BUILD_DIR"
cp -a packaging/aur/. "$BUILD_DIR/"
chown -R aur-builder:aur-builder "$BUILD_DIR"

generated="$(mktemp)"
runuser -u aur-builder -- bash -c "cd '$BUILD_DIR' && makepkg --printsrcinfo" > "$generated"
diff -u "$BUILD_DIR/.SRCINFO" "$generated"
rm -f "$generated"

runuser -u aur-builder -- bash -c "cd '$BUILD_DIR' && makepkg --verifysource"

expected_metainfo="$(sed -n 's/^[[:space:]]*sha256sums = //p' "$BUILD_DIR/.SRCINFO")"
if [[ -n "$expected_metainfo" ]]; then
  actual_metainfo="$(sha256sum "${BUILD_DIR}/wordhunter-${version}.metainfo.xml" | cut -d' ' -f1)"
  test "$actual_metainfo" = "$expected_metainfo"
fi

expected_appimage="$(sed -n 's/^[[:space:]]*sha256sums_x86_64 = //p' "$BUILD_DIR/.SRCINFO")"
test -n "$expected_appimage"
actual_appimage="$(sha256sum "${BUILD_DIR}/WordHunter-${version}-x86_64.AppImage" | cut -d' ' -f1)"
test "$actual_appimage" = "$expected_appimage"

runuser -u aur-builder -- bash -c "
  set -euo pipefail
  cd '$BUILD_DIR'
  namcap PKGBUILD | tee namcap-pkgbuild.log
  if grep -Eq ' E: ' namcap-pkgbuild.log; then
    echo 'namcap reported a PKGBUILD error.' >&2
    exit 1
  fi
  makepkg --syncdeps --noconfirm --cleanbuild
"

mapfile -t packages < <(find "$BUILD_DIR" -maxdepth 1 -type f -name 'wordhunter-bin-*.pkg.tar.zst' -print)
test "${#packages[@]}" -eq 1
package="${packages[0]}"
namcap "$package" | tee "$BUILD_DIR/namcap-package.log"

contents="$(mktemp)"
metadata="$(mktemp)"
bsdtar -tf "$package" > "$contents"
bsdtar -xOf "$package" .PKGINFO > "$metadata"

for required in \
  opt/wordhunter/AppRun \
  opt/wordhunter/usr/bin/wordhunter-native \
  usr/bin/wordhunter \
  usr/share/applications/com.wordhunter.app.desktop \
  usr/share/icons/hicolor/256x256/apps/com.wordhunter.app.png \
  usr/share/metainfo/com.wordhunter.app.metainfo.xml; do
  grep -Fxq "$required" "$contents" || {
    echo "Package is missing $required" >&2
    exit 1
  }
done
! grep -Eq '\.AppImage$' "$contents"

grep -Fxq 'pkgname = wordhunter-bin' "$metadata"
grep -Fxq "pkgver = ${version}-1" "$metadata"
for dependency in \
  alsa-lib fontconfig gcc-libs glibc hicolor-icon-theme libglvnd \
  libx11 libxcb libxcursor libxi libxkbcommon libxkbcommon-x11 \
  libxrandr mesa wayland xdg-utils; do
  grep -Fxq "depend = ${dependency}" "$metadata"
done
! grep -Eq '^depend = fuse2([<>=].*)?$' "$metadata"
rm -f "$contents" "$metadata"

pacman -U --noconfirm "$package"
test "$(pacman -Q wordhunter-bin)" = "wordhunter-bin ${version}-1"
pacman -Qkk wordhunter-bin

desktop=/usr/share/applications/com.wordhunter.app.desktop
metainfo=/usr/share/metainfo/com.wordhunter.app.metainfo.xml
desktop-file-validate "$desktop"
appstreamcli validate --no-net "$metainfo"
grep -Fxq 'Exec=wordhunter' "$desktop"
grep -Fq '<launchable type="desktop-id">com.wordhunter.app.desktop</launchable>' "$metainfo"
grep -Fq '<binary>wordhunter</binary>' "$metainfo"
test "$(readlink -f "$(command -v wordhunter)")" = '/usr/bin/wordhunter'

ldd_output="$(ldd /opt/wordhunter/usr/bin/wordhunter-native 2>&1 || true)"
if grep -F 'not found' <<<"$ldd_output"; then
  echo "Unresolved dynamic dependency in wordhunter-native" >&2
  exit 1
fi

"$SCRIPT_DIR/smoke-gui.sh" --seconds 20 --user aur-builder -- dbus-run-session -- wordhunter
