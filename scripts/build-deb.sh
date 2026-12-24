#!/bin/bash
set -eu
VER=0.2.0
PKG=/tmp/debpkg
rm -rf "$PKG"
mkdir -p "$PKG/DEBIAN" \
         "$PKG/usr/bin" \
         "$PKG/usr/lib/instinct-cast" \
         "$PKG/usr/share/applications" \
         "$PKG/usr/share/icons/hicolor/256x256/apps" \
         "$PKG/usr/share/doc/instinct-cast"

cp /tmp/cast-build/target/release/cast-spike "$PKG/usr/bin/instinct-cast"
chmod 755 "$PKG/usr/bin/instinct-cast"
cp /tmp/ffmpeg-8.1.3/ffmpeg "$PKG/usr/lib/instinct-cast/ffmpeg"
chmod 755 "$PKG/usr/lib/instinct-cast/ffmpeg"
cp /workspace/cast-spike/site/assets/app-icon.png "$PKG/usr/share/icons/hicolor/256x256/apps/instinct-cast.png"

cat > "$PKG/usr/share/applications/instinct-cast.desktop" <<'EOF'
[Desktop Entry]
Type=Application
Name=Instinct Cast
Name[ar]=Instinct Cast — بث الشاشة
GenericName=Screen cast receiver
Comment=Show your phone's screen on this computer
Comment[ar]=اعرض شاشة موبايلك على الكمبيوتر
Exec=instinct-cast
Icon=instinct-cast
Terminal=false
Categories=Network;AudioVideo;GTK;
Keywords=cast;chromecast;mirror;screen;
StartupWMClass=instinct-cast
EOF

cp /workspace/cast-spike/THIRD-PARTY-NOTICES.md "$PKG/usr/share/doc/instinct-cast/"
cp /workspace/cast-spike/README.ar.md "$PKG/usr/share/doc/instinct-cast/README.md"
cat > "$PKG/usr/share/doc/instinct-cast/copyright" <<'EOF'
Format: https://www.debian.org/doc/packaging-manuals/copyright-format/1.0/
Upstream-Name: instinct-cast

Files: *
Copyright: 2026 Abanoub Nassif
License: MIT

Files: usr/lib/instinct-cast/ffmpeg
Copyright: the FFmpeg developers
License: LGPL-2.1-or-later
 Built without --enable-gpl, so this binary is LGPL-2.1-or-later.
 Source: https://ffmpeg.org/releases/ffmpeg-8.1.3.tar.xz
 Configure: --disable-everything --disable-programs --enable-ffmpeg --disable-doc
  --disable-network --disable-autodetect --disable-x86asm --disable-debug
  --disable-iconv --disable-zlib --disable-shared --enable-static --enable-small
  --enable-decoder=h264,opus,aac --enable-parser=h264,aac
  --enable-demuxer=h264,ogg,aac --enable-encoder=rawvideo,opus,aac,pcm_s16le
  --enable-muxer=rawvideo,pcm_s16le,ogg,adts
  --enable-filter=scale,pad,format,format_black,aresample,anull
  --enable-swscale --enable-swresample --enable-avfilter
  --enable-protocol=pipe,file --enable-pthreads --extra-ldflags=-static
EOF

SIZE_KB=$(du -sk "$PKG/usr" | cut -f1)
cat > "$PKG/DEBIAN/control" <<EOF
Package: instinct-cast
Version: $VER
Section: net
Priority: optional
Architecture: amd64
Installed-Size: $SIZE_KB
Depends: libc6 (>= 2.31), libgcc-s1, libasound2 | libasound2t64
Maintainer: Abanoub Nassif <abanoub@localhost>
Homepage: https://github.com/Abanoub-Nassif/instinct-cast
Description: Receive phone screen casts on your computer
 Turns your computer into a Chromecast-style screen receiver: it appears in the
 phone's Cast / screen-cast list next to the TV, and the phone's screen is shown
 in a window, fullscreen with one click. Everything stays on the local network.
 .
 ffmpeg is bundled, so nothing else has to be installed.
EOF

cat > "$PKG/DEBIAN/postinst" <<'EOF'
#!/bin/sh
set -e
if [ -x /usr/bin/gtk-update-icon-cache ]; then
  gtk-update-icon-cache -q /usr/share/icons/hicolor 2>/dev/null || true
fi
if command -v update-desktop-database >/dev/null 2>&1; then
  update-desktop-database -q /usr/share/applications 2>/dev/null || true
fi
exit 0
EOF
chmod 755 "$PKG/DEBIAN/postinst"

cat > "$PKG/DEBIAN/postrm" <<'EOF'
#!/bin/sh
set -e
if [ -x /usr/bin/gtk-update-icon-cache ]; then
  gtk-update-icon-cache -q /usr/share/icons/hicolor 2>/dev/null || true
fi
exit 0
EOF
chmod 755 "$PKG/DEBIAN/postrm"

mkdir -p /workspace/cast-spike/dist
dpkg-deb --root-owner-group -Zxz -z9 --build "$PKG" "/workspace/cast-spike/dist/instinct-cast_${VER}_amd64.deb" >/dev/null
ls -la "/workspace/cast-spike/dist/instinct-cast_${VER}_amd64.deb"
dpkg-deb -I "/workspace/cast-spike/dist/instinct-cast_${VER}_amd64.deb" | head -20
