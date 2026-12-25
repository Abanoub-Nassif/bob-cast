<p align="center"><img src="assets/icon.png" width="96" height="96" alt="Bob Cast icon"></p>

# Bob Cast

Turn any computer into a **Chromecast-style screen receiver**: your phone sees it in the
screen-cast / "Cast" list next to the TV, you tap it, and the phone's screen appears in a
window on the computer, fullscreen with one click. No cable, no app on the phone, no
internet, no cloud. Everything stays on your LAN.

Arabic documentation: [README.ar.md](README.ar.md) · Download page: https://abanoub-nassif.github.io/bob-cast/

## Status

Linux build works end to end: discovery, connection, certificate device-auth, cast
streaming receive (AES-128-CTR decryption, H.264 depacketization, decode, display) and audio.
Windows and macOS builds are in progress.

Known limits:

- **H.264 only**: VP8 (used by Chrome tab casting) is not supported.
- **Certificate acceptance varies by sender.** Real phones normally trust the receiver's
  self-signed certificate on first use; some senders (desktop Chrome) reject it.
- Frame loss is not repaired (no NACK/retransmit), so a bad Wi-Fi link shows stutter.

## Install (Linux)

Download `bob-cast_0.3.0_amd64.deb` (5.5 MB) from the
[v0.3.0 release](https://github.com/Abanoub-Nassif/bob-cast/releases/tag/v0.3.0), double-click it and
press **Install**. No terminal needed. The package bundles ffmpeg and adds **Bob Cast** to your
applications menu. Ubuntu 22.04+ (64-bit), about 19 MB installed.

> **0.3.1 is coming with security fixes.** This 0.3.0 build has no approval prompt, so any
> device on the same network can start a cast to the window. Keep the receiver off networks
> you do not trust until 0.3.1 ships.

## Install (Android)

Download `BobCast-1.1.2.apk` from the
[v1.1.2 release](https://github.com/Abanoub-Nassif/bob-cast/releases/tag/v1.1.2) and open it on the
phone. The app receives a cast as a screen, and it sends the phone's screen to a computer running
Bob Cast. Allow installing from outside the store the first time.

## How it works

1. **Discovery**: advertises `_googlecast._tcp.local` over mDNS with the usual TXT records
   (`id`, `md`, `fn`, `ca`, `st`, `ve`), so the phone lists the computer as a cast target.
2. **Control**: a TLS server on `8009` speaks CASTV2 (length-prefixed protobuf). It answers
   the sender's device-auth challenge by signing it with the receiver's RSA key, then handles
   `GET_STATUS`, `LAUNCH`, media `LOAD`/`PLAY`/`PAUSE` and the heartbeat.
3. **Mirroring**: on the `urn:x-cast:com.google.cast.webrtc` namespace the sender offers
   streams; we answer with a UDP port, receive RTP, decrypt each frame with AES-128-CTR
   (nonce = frame id in bytes 8..12, XORed with the `aesIvMask` from the offer), depacketize
   H.264 and feed ffmpeg, which hands RGBA frames to the window.

This is Cast Streaming, **not** WebRTC: no SDP, no ICE, no DTLS.

## Build

Requires Rust 1.80+ and `openssl` on the build machine.

```bash
cargo build --release
./target/release/bob-cast --name "Bob Cast (PC)"
```

Runtime requirements on Linux:

- `ffmpeg`: the `.deb` bundles its own copy, so nothing to install. A build from source needs
  ffmpeg in `PATH`, next to the binary, or set `CAST_FFMPEG=/path/to/ffmpeg`;
  `scripts/build-appimage.sh` bundles it into the AppImage.
- `openssl` (used once at startup to generate the device certificate in `~/.local/share/bob-cast`)
- Ports: `8009/tcp`, `5353/udp`, plus an ephemeral UDP port for media

## Tests

`test/` holds the sender used to verify the receiver without a phone:

- `sender.js`: a real third-party CASTV2 client (`castv2-client`) that discovers the device,
  connects, launches the Default Media Receiver and loads media.
- `mirror-sender.js`: a cast-streaming sender: launches the mirroring app, sends a real
  OFFER, then streams AES-128-CTR encrypted H.264 RTP packets.

```bash
cd test && npm install castv2-client bonjour-service
node sender.js          # protocol path
node mirror-sender.js   # mirroring path
```

## Packaging

```bash
./scripts/build-deb.sh        # the download offered on the site
./scripts/build-appimage.sh   # needs appimagetool on PATH
```

No AppImage is published at the moment: the `.deb` is the supported download.

## Contributing

Issues and pull requests are welcome. Please keep the honest-status section accurate: if a
platform or feature does not work, say so in the PR rather than in the release notes only.

## License

- Source code in this repository: **MIT** (see `LICENSE`).
- `bob-cast_0.3.0_amd64.deb` bundles an unmodified **ffmpeg** binary, which is **GPLv3**, so the
  package as a whole is distributed under GPLv3-compatible terms.
- An AppImage built with `scripts/build-appimage.sh` also bundles that **ffmpeg** binary, so it is
  distributed under the same GPLv3-compatible terms. See `THIRD-PARTY-NOTICES.md`.

Rust crate dependencies are MIT/Apache-2.0; the notable exception is `ring`
(ISC-style) and `rustls` (Apache-2.0/MIT).
