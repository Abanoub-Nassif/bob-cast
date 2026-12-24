# Instinct Cast

Turn any computer into a **Chromecast-style screen receiver**: your phone sees it in the
screen-cast / "Cast" list next to the TV, you tap it, and the phone's screen appears in a
window on the computer — fullscreen with one click. No cable, no app on the phone, no
internet, no cloud. Everything stays on your LAN.

Arabic documentation: [README.ar.md](README.ar.md) · Download page: https://abanoub-nassif.github.io/instinct-cast/

## Status

Linux build works end to end: discovery, connection, certificate device-auth, cast
streaming receive (AES-128-CTR decryption, H.264 depacketization, decode, display).
Windows and macOS builds are in progress.

Known limits (honest list):

- **No audio** yet — video only.
- **H.264 only** — VP8 (used by Chrome tab casting) is not supported.
- **Certificate acceptance varies by sender.** Real phones normally trust the receiver's
  self-signed certificate on first use; some senders (desktop Chrome) reject it.
- Frame loss is not repaired (no NACK/retransmit), so a bad Wi-Fi link shows stutter.

## Install (Linux)

Download `instinct-cast_0.1.0_amd64.deb` from the
[latest release](https://github.com/Abanoub-Nassif/instinct-cast/releases/latest), double-click it and
press **Install** — no terminal needed. The package bundles ffmpeg and puts **Instinct Cast** in your
applications menu. Ubuntu 22.04+ (64-bit).

The same release also carries `InstinctCast-x86_64.AppImage`, a 5 MB single-file build for advanced
users. It does **not** bundle ffmpeg, so ffmpeg must already be installed on the system.

## How it works

1. **Discovery** — advertises `_googlecast._tcp.local` over mDNS with the usual TXT records
   (`id`, `md`, `fn`, `ca`, `st`, `ve`), so the phone lists the computer as a cast target.
2. **Control** — a TLS server on `8009` speaks CASTV2 (length-prefixed protobuf). It answers
   the sender's device-auth challenge by signing it with the receiver's RSA key, then handles
   `GET_STATUS`, `LAUNCH`, media `LOAD`/`PLAY`/`PAUSE` and the heartbeat.
3. **Mirroring** — on the `urn:x-cast:com.google.cast.webrtc` namespace the sender offers
   streams; we answer with a UDP port, receive RTP, decrypt each frame with AES-128-CTR
   (nonce = frame id in bytes 8..12, XORed with the `aesIvMask` from the offer), depacketize
   H.264 and feed ffmpeg, which hands RGBA frames to the window.

This is Cast Streaming, **not** WebRTC: no SDP, no ICE, no DTLS.

## Build

Requires Rust 1.80+ and `openssl` on the build machine.

```bash
cargo build --release
./target/release/cast-spike --name "Instinct Cast (PC)"
```

Runtime requirements on Linux:

- `ffmpeg` — the published **Instinct Cast Lite** AppImage does **not** bundle it, so install it
  once with `sudo apt install ffmpeg`. On a plain build it must be in `PATH`, next to the binary,
  or set `CAST_FFMPEG=/path/to/ffmpeg`. (A full build can bundle ffmpeg instead; see
  `scripts/build-appimage.sh`.)
- `openssl` (used once at startup to generate the device certificate in `/tmp`)
- Ports: `8009/tcp`, `5353/udp`, plus an ephemeral UDP port for media

## Tests

`test/` holds the sender used to verify the receiver without a phone:

- `sender.js` — a real third-party CASTV2 client (`castv2-client`) that discovers the device,
  connects, launches the Default Media Receiver and loads media.
- `mirror-sender.js` — a cast-streaming sender: launches the mirroring app, sends a real
  OFFER, then streams AES-128-CTR encrypted H.264 RTP packets.

```bash
cd test && npm install castv2-client bonjour-service
node sender.js          # protocol path
node mirror-sender.js   # mirroring path
```

## Packaging (Linux AppImage)

```bash
./scripts/build-appimage.sh   # needs appimagetool on PATH
```

## Contributing

Issues and pull requests are welcome. Please keep the honest-status section accurate: if a
platform or feature does not work, say so in the PR rather than in the release notes only.

## License

- Source code in this repository: **MIT** (see `LICENSE`).
- The Linux release carries two builds. `instinct-cast_0.1.0_amd64.deb` bundles an unmodified
  **ffmpeg** binary, which is **GPLv3**, so the package as a whole is distributed under
  GPLv3-compatible terms. `InstinctCast-x86_64.AppImage` is the **Lite** build: it does **not** bundle
  ffmpeg (it uses the ffmpeg installed on the system), so the AppImage itself ships only MIT code.
- A full build (see `scripts/build-appimage.sh`) bundles an unmodified **ffmpeg** binary, which is
  **GPLv3** (`--enable-gpl --enable-version3`); that AppImage as a whole is distributed under
  GPLv3-compatible terms. See `THIRD-PARTY-NOTICES.md`.

Rust crate dependencies are MIT/Apache-2.0; the notable exception is `ring`
(ISC-style) and `rustls` (Apache-2.0/MIT).
