# Snap package

Word Hunter's Snap recipe repackages the already validated Linux Debian
artifact (`wordhunter-native`). It does not rebuild the application.
The pinned input for version 1.2.0 is:

- URL: `https://github.com/Ironship/WordHunter/releases/download/WordHunter1.2.0/word-hunter_1.2.0_amd64.deb`
- size: `16,037,370` bytes
- SHA-256: `6bc82dd94f23b6ff66aed1bc38f2dc10b2a1d87bf669400be724c8e88f454a63`

Snapcraft's `dump` plugin supports a remote Debian package as `source-type:
deb`, and `source-checksum` verifies it before unpacking. This keeps the Snap
payload tied to the public release that users can audit independently.

## Runtime design

The recipe targets AMD64 on `core24`. It uses `confinement: strict` and the
stable GNOME extension. On this base, Snapcraft 9 supplies the GNOME 46
platform, its WebKitGTK 4.1 layout, and the `gpu-2404` content interface backed
by Canonical's `mesa-2404` provider. The generated GPU wrapper configures the
runtime paths, while the generated cleanup part removes duplicate graphics
libraries pulled in by Debian dependencies. This keeps Mesa's loader and
drivers on one compatible content-snap stack. Word Hunter adds only the
interfaces required by its own features:

- `network` for online dictionaries and model downloads;
- `network-bind` for Word Hunter's local server;
- `browser-support` for the sandboxed WebKitGTK web content used by Tauri;
- `audio-playback` for text-to-speech and media playback;
- `home` for books, subtitles, exports, and imports under
  the non-hidden part of the home directory;
- `removable-media` for optional files under `/media`, `/run/media`, and
  `/mnt`.

`removable-media` does not normally auto-connect. A user who needs it must run:

```sh
sudo snap connect word-hunter:removable-media
```

The public Debian package ships the standalone native `wordhunter-native`
binary (no WebKitGTK or bundled PaddleOCR runtime in `1.2.0`). Graphics,
fontconfig, Wayland/X11, and `mesa-2404` drivers come from the `gnome-46-2404`
and `mesa-2404` content snaps; `dbus-daemon`, `dbus-session-bus-common`,
`poppler-utils`, `python3`, and `libasound2t64` are staged from the core24
archive. AppStream metainfo is staged from `packaging/linux/com.wordhunter.app.metainfo.xml`.
Snap confinement remaps the application home directory. Word Hunter's config,
learning data, and downloaded translation models therefore
stay in the Snap-specific user data area. The OCR runtime and its bundled
models remain read-only inside the Snap. Files selected elsewhere in the
user's home or on removable media remain subject to the declared interface
connections.

## CI validation

`.github/workflows/packaging.yml` (job `snap`, using `.github/scripts/validate-snap.sh`) is build-only. On an Ubuntu 24.04
GitHub-hosted runner it:

1. builds the Snap with the official Snapcraft build action, pinned to its
   immutable commit, on the Snapcraft `9.x/stable` track;
2. uploads the resulting `.snap` as a workflow artifact;
3. unpacks it and checks its metadata, `wordhunter-native` binary, desktop entry,
   icons, AppStream metainfo, GNOME and Mesa content integration,
   and absence of duplicated Mesa payload drivers;
4. installs it with `--dangerous` only inside the disposable CI runner and
   verifies that the GUI remains alive under Xvfb for the smoke-test window.
   GitHub-hosted runners cannot move their agent service into a Snap app cgroup,
   so the GUI is launched through `snap run --shell`, which still enters the
   app's confined environment and executes its command chain. The private D-Bus
   session is created only after entering that environment. For this CI-only
   bus, the workflow writes a copy of the staged `session.conf` under
   `$SNAP_USER_DATA` and removes only its service-activation and local-include
   directives. The resulting config retains the packaged listen, authentication,
   policy, and limit settings without trying to read host-absolute `/usr/share`
   or `/etc/dbus-1` paths that strict confinement intentionally blocks. Normal
   desktop launches continue to use the user's existing session bus. The
   ephemeral bus also sets `<apparmor mode="disabled"/>`, because a nested D-Bus
   daemon cannot query its own bus mediation context from this Snap profile.
   That disables only D-Bus message mediation on the private test bus; the
   kernel-enforced strict Snap profile remains active for every process.
   The Xvfb-only launch also sets `LIBGL_ALWAYS_SOFTWARE=1` and
   `WORDHUNTER_NATIVE_RENDERER=glow`, preventing headless runners from failing
   when hardware GL/Vulkan is unavailable. These variables are not part of the
   Snap manifest or normal runtime; installed desktop launches keep their
   standard GPU acceleration.

No workflow publishes to the Snap Store and no store credentials are read.

## Publication gate

Publishing remains blocked until the maintainer:

1. signs in with Ubuntu One and reserves the `word-hunter` name (or updates the
   recipe to the reserved name);
2. manually tests imports, exports, TTS, model downloads, and OCR under
   strict confinement on a supported desktop;
3. reviews any AppArmor denials, especially external import/export files and
   speech-service integration;
4. creates narrowly scoped Snap Store credentials only after that review.

Store publication should be added as a separate, approval-gated workflow. Do
not add `snapcore/action-publish` or `SNAPCRAFT_STORE_CREDENTIALS` to the build
validation workflow.

## References

- [Tauri Snapcraft distribution guide](https://v2.tauri.app/distribute/snapcraft/)
- [Snapcraft GNOME extension](https://documentation.ubuntu.com/snapcraft/latest/reference/extensions/gnome-extension/)
- [Snapcraft GPU extension](https://documentation.ubuntu.com/snapcraft/latest/reference/extensions/gpu-extension/)
- [Snapcraft dump plugin and remote Debian sources](https://documentation.ubuntu.com/snapcraft/latest/how-to/crafting/include-local-files-and-remote-resources/)
- [Snap confinement](https://documentation.ubuntu.com/security/security-features/privilege-restriction/snap-confinement/)
- [Snap interfaces](https://snapcraft.io/docs/reference/interfaces/)
- [Official Snapcraft build action](https://github.com/snapcore/action-build)
