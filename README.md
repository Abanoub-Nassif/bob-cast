# Bob Cast

<img src="assets/icons/bob-cast-128.png" width="96" alt="Bob Cast">

Turn any computer into a **Chromecast-style screen receiver**: your phone sees it in the
screen-cast / "Cast" list next to the TV, you tap it, and the phone's screen appears in a
window on the computer — fullscreen with one click. No cable, no app on the phone, no
internet, no cloud. Everything stays on your LAN.

Arabic documentation: [README.ar.md](README.ar.md) · Download page: https://abanoub-nassif.github.io/bob-cast/

## Status

Linux build works end to end: discovery, connection, certificate device-auth, cast
streaming receive (AES-128-CTR decryption, H.264 depacketization, decode, display) with
the phone's audio decoded (opus or aac) and played on the default output.
Windows and macOS builds are in progress.

Known limits (honest list):

- **Audio goes to the system default output** — there is no per-app device picker yet,
  and the phone's volume keys only move the stream volume, not the system mixer.
- **H.264 only** — VP8 (used by Chrome tab casting) is not supported.
- **Certificate acceptance varies by sender.** Real phones normally trust the receiver's
  self-signed certificate on first use; some senders (desktop Chrome) reject it.
- Frame loss is not repaired (no NACK/retransmit), so a bad Wi-Fi link shows stutter.

## How it works

1. **Discovery** — advertises `_googlecast._tcp.local` over mDNS with the usual TXT records
   (`id`, `md`, `fn`, `ca`, `st`, `ve`), so the phone lists the computer as a cast target.
2. **Control** — a TLS server on `8009` speaks CASTV2 (length-prefixed protobuf). It answers
   the sender's device-auth challenge by signing it with the receiver's RSA key, then handles
   `GET_STATUS`, `LAUNCH`, media `LOAD`/`PLAY`/`PAUSE` and the heartbeat.
3. **Mirroring** — on the `urn:x-cast:com.google.cast.webrtc` namespace the sender offers
   streams; we answer with a UDP port, receive RTP, decrypt each frame with AES-128-CTR
   (nonce = frame id in bytes 8..12, XORed with the `aesIvMask` from the offer), depacketize
   H.264 and feed ffmpeg, which hands RGBA frames to the window. The offer's audio
   stream has its own ssrc and AES key; its packets are decrypted the same way, wrapped
   in Ogg (opus) or ADTS (aac) and decoded to PCM that the sound card plays.

This is Cast Streaming, **not** WebRTC: no SDP, no ICE, no DTLS.

## Running flags

- `--name "Bob Cast (PC)"` sets the name the phone sees in its cast list.
- `--port 8009` changes the CASTV2 port.
- `--verbose` prints every CASTV2 message, with key material redacted (`"aesKey":"***"`).
- `--auto-accept` skips the per-connection approval dialog. Scripted tests only: any
  device on the network is accepted, and the app says so at startup.

## Build

Requires Rust 1.80+ and `libasound2-dev` (cpal needs ALSA headers). No openssl:
the device certificate and its RSA key are generated in-process by the `rsa` crate.

```bash
cargo build --release
./target/release/bob-cast --name "Bob Cast (PC)"
```

Runtime requirements on Linux:

- the bundled `ffmpeg` at `/usr/lib/bob-cast/ffmpeg` (the .deb installs it); a
  plain `cargo build` can point at another one with `CAST_FFMPEG=/path/to/ffmpeg`
- Ports: `8009/tcp`, `5353/udp`, plus an ephemeral UDP port for media
- The device identity lives in `~/.local/share/bob-cast` (0700, files 0600)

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

## Packaging (Linux)

```bash
./scripts/build-ffmpeg.sh      # builds the minimal LGPL ffmpeg used by the packages
./scripts/build-deb.sh         # -> dist/bob-cast_<version>_amd64.deb
./scripts/build-appimage.sh    # -> dist/BobCast-x86_64.AppImage (needs appimagetool)
```

The `.deb` installs the app, the bundled ffmpeg, the desktop entry and the icon, so it
can be installed by double-clicking it in Files / Ubuntu Software.

## Contributing

Issues and pull requests are welcome. Please keep the honest-status section accurate: if a
platform or feature does not work, say so in the PR rather than in the release notes only.

## License

- Source code in this repository: **MIT** (see `LICENSE`).
- The Linux packages ship a **minimal ffmpeg** build (8.1.3) as a separate executable,
  licensed **LGPL-2.1-or-later** — built without `--enable-gpl`, so no GPL obligation
  applies to the package. Exact configure line and source link in `THIRD-PARTY-NOTICES.md`.

Rust crate dependencies are MIT/Apache-2.0; the notable exception is `ring`
(ISC-style) and `rustls` (Apache-2.0/MIT).
