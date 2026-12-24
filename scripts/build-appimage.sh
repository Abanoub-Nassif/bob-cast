#!/bin/bash
# Builds the Linux AppImage: bundles the release binary plus ffmpeg (and the
# shared libraries ffmpeg needs) so the result runs with nothing installed.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
OUT="${OUT:-$ROOT/dist/InstinctCast-x86_64.AppImage}"
APPDIR="$(mktemp -d)/AppDir"
FFMPEG="${FFMPEG:-$(command -v ffmpeg || true)}"

if [ -z "$FFMPEG" ]; then
  echo "ffmpeg not found. Set FFMPEG=/path/to/ffmpeg" >&2
  exit 1
fi

cargo build --release --manifest-path "$ROOT/Cargo.toml"

mkdir -p "$APPDIR/usr/bin" "$APPDIR/usr/lib"
cp "$ROOT/target/release/cast-spike" "$APPDIR/usr/bin/cast-receiver"
cp "$FFMPEG" "$APPDIR/usr/bin/ffmpeg"
while read -r lib; do
  [ -f "$lib" ] && cp -n "$lib" "$APPDIR/usr/lib/" || true
done < <(ldd "$FFMPEG" | awk '{print $3}' | grep '^/')

cat > "$APPDIR/AppRun" <<'EOF'
#!/bin/sh
HERE="$(dirname "$(readlink -f "$0")")"
export LD_LIBRARY_PATH="$HERE/usr/lib:${LD_LIBRARY_PATH}"
exec "$HERE/usr/bin/cast-receiver" "$@"
EOF
chmod +x "$APPDIR/AppRun"

cat > "$APPDIR/instinct-cast.desktop" <<'EOF'
[Desktop Entry]
Type=Application
Name=Instinct Cast
Comment=Receive phone screen casts on this computer
Exec=cast-receiver
Icon=instinct-cast
Categories=Network;AudioVideo;
Terminal=false
EOF

cp "$ROOT/site/assets/app-icon.png" "$APPDIR/instinct-cast.png"

mkdir -p "$(dirname "$OUT")"
ARCH=x86_64 appimagetool "$APPDIR" "$OUT"
echo "built $OUT"
