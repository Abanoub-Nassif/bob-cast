# Third-party notices

## ffmpeg (bundled with the Linux packages)

- Component: a **minimal ffmpeg build** (decoder + rawvideo output only), version **8.1.3**.
- License: **LGPL-2.1-or-later**. It is built **without** `--enable-gpl` and without any
  GPL-only library, so the GPL does not apply to it or to the packages that ship it.
- It is shipped as a **separate executable** (`/usr/lib/instinct-cast/ffmpeg` in the .deb,
  `usr/bin/ffmpeg` inside the AppImage) that the application runs as a child process over a
  pipe. It is not linked into the application, so this repository's MIT license is unaffected.
- Source: <https://ffmpeg.org/releases/ffmpeg-8.1.3.tar.xz>
- Exact configuration used (see `scripts/build-ffmpeg.sh`):

```
./configure \
  --disable-everything \
  --disable-programs --enable-ffmpeg \
  --disable-doc --disable-network --disable-autodetect --disable-x86asm \
  --disable-debug --disable-iconv --disable-zlib --disable-shared --enable-static \
  --enable-small \
  --enable-decoder=h264,opus,aac --enable-parser=h264,aac \
  --enable-demuxer=h264,ogg,aac \
  --enable-encoder=rawvideo,opus,aac,pcm_s16le \
  --enable-muxer=rawvideo,pcm_s16le,ogg,adts \
  --enable-filter=scale,pad,format,format_black,aresample,anull \
  --enable-swscale --enable-swresample --enable-avfilter \
  --enable-protocol=pipe,file \
  --enable-pthreads \
  --extra-ldflags="-static"
```

The resulting binary is statically linked and about 4.2 MB.

If you prefer to use the ffmpeg already installed on your system, delete the bundled binary
and point `CAST_FFMPEG` at the system one.

## Rust crates

The binary links the following main crates (all MIT / Apache-2.0 unless noted):

| Crate | License |
|---|---|
| eframe / egui | MIT OR Apache-2.0 |
| rustls | Apache-2.0 OR MIT |
| ring | ISC-style (OpenSSL-derived) |
| mdns-sd | MIT OR Apache-2.0 |
| serde_json | MIT OR Apache-2.0 |
| aes, ctr | MIT OR Apache-2.0 |
| rsa | MIT OR Apache-2.0 |

Full dependency licenses: run `cargo license` or `cargo deny list` in the repository.

## Fonts on the download page

The GitHub Pages site loads **Cairo** from Google Fonts under the SIL Open Font License 1.1.
