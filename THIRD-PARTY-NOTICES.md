# Third-party notices

## ffmpeg (bundled in the Linux AppImage)

- Component: `ffmpeg` (libavformat, libavcodec, libavutil, libswscale …)
- Version bundled for the Linux build: **8.1.3**
- License: **GNU General Public License v3** — the binary was configured with
  `--enable-gpl --enable-version3` (plus `--enable-libx264`, `--enable-libx265`,
  `--enable-libaom`, `--enable-libdav1d`, `--enable-libvpx`, `--enable-libass`,
  `--enable-libmp3lame`, `--enable-libopus`, `--enable-libvorbis`, `--enable-libwebp`,
  `--enable-libfreetype`, `--enable-libfontconfig`, `--enable-libfribidi`,
  `--enable-libharfbuzz`, `--enable-libxml2`, `--enable-openssl`).
- The binary is **unmodified**. Its complete corresponding source is available from
  <https://ffmpeg.org/download.html> (release 8.1.3) and can be rebuilt with the
  configuration line above.
- Because the AppImage bundles GPLv3 software, **the AppImage as a whole is distributed
  under GPLv3-compatible terms**. The source of this project is public in this repository
  under the MIT license, which is compatible with the GPL.

If you prefer a build without GPL components, delete `usr/bin/ffmpeg` from the AppDir before
packaging and install ffmpeg from your distribution instead — the application then uses the
system `ffmpeg` found in `PATH`.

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

Full dependency licenses: run `cargo license` or `cargo deny list` in the repository.

## Fonts on the download page

The GitHub Pages site loads **Cairo** from Google Fonts under the SIL Open Font License 1.1.
