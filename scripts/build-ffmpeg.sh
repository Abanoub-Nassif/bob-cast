#!/bin/bash
# Builds the minimal, statically linked ffmpeg used by the Linux packages.
# Only what the receiver needs: H.264 decoding in, raw RGBA frames out.
# Built without --enable-gpl, so the result is LGPL-2.1-or-later.
set -euo pipefail

VERSION="${FFMPEG_VERSION:-8.1.3}"
WORK="${WORK:-/tmp/instinct-cast-ffmpeg}"
OUT="${OUT:-$(cd "$(dirname "$0")/.." && pwd)/dist/ffmpeg-min}"

mkdir -p "$WORK" "$(dirname "$OUT")"
cd "$WORK"
if [ ! -d "ffmpeg-$VERSION" ]; then
  [ -f "ffmpeg-$VERSION.tar.xz" ] || curl -sSLO "https://ffmpeg.org/releases/ffmpeg-$VERSION.tar.xz"
  tar xf "ffmpeg-$VERSION.tar.xz"
fi
cd "ffmpeg-$VERSION"

./configure \
  --disable-everything \
  --disable-programs --enable-ffmpeg \
  --disable-doc --disable-network --disable-autodetect --disable-x86asm \
  --disable-debug --disable-iconv --disable-zlib --disable-shared --enable-static \
  --enable-small \
  --enable-decoder=h264 --enable-parser=h264 --enable-demuxer=h264 \
  --enable-encoder=rawvideo --enable-muxer=rawvideo \
  --enable-filter=scale,pad,format --enable-swscale --enable-avfilter \
  --enable-protocol=pipe,file \
  --enable-pthreads \
  --extra-ldflags="-static"

make -j"$(nproc)"
cp ffmpeg "$OUT"
echo "built $OUT ($(du -h "$OUT" | cut -f1))"
