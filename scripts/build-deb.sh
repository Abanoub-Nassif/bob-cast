#!/bin/bash
# Build the .deb from a clean checkout.
#   scripts/build-deb.sh              uses target/release/bob-cast + vendor/ffmpeg/ffmpeg
#   BIN=... FFMPEG=... scripts/build-deb.sh   overrides either one
set -eu
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
VER="$(sed -n 's/^version = "\(.*\)"/\1/p' "$ROOT/Cargo.toml" | head -1)"
BIN="${BIN:-$ROOT/target/release/bob-cast}"
FFMPEG="${FFMPEG:-$ROOT/vendor/ffmpeg/ffmpeg}"
OUT="${OUT:-$ROOT/dist}"
[ -x "$BIN" ] || { echo "missing binary: $BIN (run cargo build --release)"; exit 1; }
[ -x "$FFMPEG" ] || { echo "missing ffmpeg: $FFMPEG (run scripts/build-ffmpeg.sh)"; exit 1; }

PKG="$(mktemp -d)/pkg"
mkdir -p "$PKG/DEBIAN" "$PKG/usr/bin" "$PKG/usr/lib/bob-cast" \
         "$PKG/usr/share/applications" "$PKG/usr/share/doc/bob-cast" \
         "$PKG/usr/share/metainfo"
for s in 64 128 256 512; do
  mkdir -p "$PKG/usr/share/icons/hicolor/${s}x${s}/apps"
  install -m 0644 "$ROOT/assets/icons/bob-cast-${s}.png" "$PKG/usr/share/icons/hicolor/${s}x${s}/apps/bob-cast.png"
done

install -m 0755 "$BIN" "$PKG/usr/bin/bob-cast"
install -m 0755 "$FFMPEG" "$PKG/usr/lib/bob-cast/ffmpeg"
install -m 0644 "$ROOT/THIRD-PARTY-NOTICES.md" "$PKG/usr/share/doc/bob-cast/"
install -m 0644 "$ROOT/README.ar.md" "$PKG/usr/share/doc/bob-cast/README.md"
install -m 0644 "$ROOT/scripts/build-ffmpeg.sh" "$PKG/usr/share/doc/bob-cast/build-ffmpeg.sh"

cat > "$PKG/usr/share/applications/bob-cast.desktop" <<'DESKTOP'
[Desktop Entry]
Type=Application
Name=Bob Cast
Name[ar]=Bob Cast — بث الشاشة
GenericName=Screen cast receiver
Comment=Show your phone's screen on this computer
Comment[ar]=اعرض شاشة موبايلك على الكمبيوتر
Exec=bob-cast
Icon=bob-cast
Terminal=false
Categories=AudioVideo;
Keywords=cast;chromecast;mirror;screen;
StartupWMClass=bob-cast
DESKTOP
chmod 0644 "$PKG/usr/share/applications/bob-cast.desktop"

cat > "$PKG/usr/share/metainfo/bob-cast.metainfo.xml" <<'META'
<?xml version="1.0" encoding="UTF-8"?>
<component type="desktop-application">
  <id>bob-cast</id>
  <name>Bob Cast</name>
  <summary>Receive phone screen casts on your computer</summary>
  <metadata_license>MIT</metadata_license>
  <project_license>MIT</project_license>
  <description>
    <p>Your phone sees the computer in its Cast / screen-cast list next to the TV. Tap it and the phone's screen and audio play in a window, fullscreen with one click. Everything stays on the local network.</p>
  </description>
  <launchable type="desktop-id">bob-cast.desktop</launchable>
  <url type="homepage">https://github.com/Abanoub-Nassif/bob-cast</url>
</component>
META

cat > "$PKG/usr/share/doc/bob-cast/copyright" <<'COPY'
Format: https://www.debian.org/doc/packaging-manuals/copyright-format/1.0/
Upstream-Name: bob-cast

Files: *
Copyright: 2026 Abanoub Nassif
License: MIT

Files: usr/lib/bob-cast/ffmpeg
Copyright: the FFmpeg developers
License: LGPL-2.1-or-later
 Built without --enable-gpl, so this binary is LGPL-2.1-or-later.
 Source: https://ffmpeg.org/releases/ffmpeg-8.1.3.tar.xz
 Build: scripts/build-ffmpeg.sh (shipped in this package as build-ffmpeg.sh)
COPY
chmod 0644 "$PKG/usr/share/doc/bob-cast/copyright"

cat > "$PKG/usr/share/doc/bob-cast/changelog" <<'CHANGELOG'
bob-cast (VERSION) unstable; urgency=medium

  * Renamed from instinct-cast to bob-cast.
  * Receives the phone's audio (opus/aac) and plays it on the default output.
  * Security pass: redacted logs, no /tmp artefacts, identity in
    ~/.local/share/bob-cast (0700/0600, create_new), media packets pinned to the
    approved peer, connection caps, poison-safe locks.
  * New icon, cleaned-up design, Arabic status text.

 -- Abanoub Nassif <abanoub.nassif@users.noreply.github.com>  DATE
CHANGELOG
sed -i "s/VERSION/$VER/; s/DATE/$(date -R)/" "$PKG/usr/share/doc/bob-cast/changelog"
chmod 0644 "$PKG/usr/share/doc/bob-cast/changelog"
gzip -9n "$PKG/usr/share/doc/bob-cast/changelog"

SIZE_KB="$(du -sk "$PKG/usr" | cut -f1)"
cat > "$PKG/DEBIAN/control" <<CONTROL
Package: bob-cast
Version: $VER
Section: video
Priority: optional
Architecture: amd64
Installed-Size: $SIZE_KB
Replaces: instinct-cast
Breaks: instinct-cast
Conflicts: instinct-cast
Depends: libc6 (>= 2.31), libgcc-s1, libasound2 | libasound2t64, libgl1, libegl1, libx11-6, libxkbcommon0, libxkbcommon-x11-0, libwayland-client0, libxcursor1, libxrandr2, libxi6
Maintainer: Abanoub Nassif <abanoub.nassif@users.noreply.github.com>
Homepage: https://github.com/Abanoub-Nassif/bob-cast
Description: Receive phone screen casts on your computer
 Turns your computer into a Chromecast-style screen receiver: it appears in the
 phone's Cast / screen-cast list next to the TV, and the phone's screen is shown
 in a window, fullscreen with one click. Everything stays on the local network.
 .
 ffmpeg is bundled, so nothing else has to be installed.
CONTROL

cat > "$PKG/DEBIAN/postinst" <<'POST'
#!/bin/sh
set -e
if [ -x /usr/bin/gtk-update-icon-cache ]; then
  gtk-update-icon-cache -q /usr/share/icons/hicolor 2>/dev/null || true
fi
if command -v update-desktop-database >/dev/null 2>&1; then
  update-desktop-database -q /usr/share/applications 2>/dev/null || true
fi
exit 0
POST
cat > "$PKG/DEBIAN/postrm" <<'POST'
#!/bin/sh
set -e
if [ -x /usr/bin/gtk-update-icon-cache ]; then
  gtk-update-icon-cache -q /usr/share/icons/hicolor 2>/dev/null || true
fi
exit 0
POST
chmod 0755 "$PKG/DEBIAN/postinst" "$PKG/DEBIAN/postrm"

# dpkg's own checksums
(cd "$PKG" && find . -path ./DEBIAN -prune -o -type f -print | sed 's#^\./##' | sort | xargs md5sum > DEBIAN/md5sums)
chmod 0644 "$PKG/DEBIAN/md5sums"

mkdir -p "$OUT"
dpkg-deb --root-owner-group -Zxz -z9 --build "$PKG" "$OUT/bob-cast_${VER}_amd64.deb" >/dev/null
rm -rf "$(dirname "$PKG")"
echo "$OUT/bob-cast_${VER}_amd64.deb"
