//! Cast Streaming receiver: the media transport real Chromecast devices use for
//! screen mirroring. Not WebRTC/SDP: plain RTP over UDP, with each frame
//! encrypted by AES-128-CTR (see openscreen cast/streaming/frame_crypto.cc).
//!
//! Wire format of one media packet:
//!   12-byte RTP header (0x80, marker|PT, seq, timestamp, ssrc)
//!   then the 7-byte Cast header: flags, frame_id low 8 bits, packet_id u16,
//!   max_packet_id u16, referenced_frame_id low 8 bits
//!   then a slice of the encrypted frame.
//!
//! We collect every packet of a frame, decrypt the whole frame with the
//! frame-id nonce, convert the H.264 payload to Annex B and push it into an
//! ffmpeg decoder that hands us RGBA frames for the window.

use std::io::{Read, Write};
use std::net::UdpSocket;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use aes::Aes128;
use ctr::cipher::{KeyIvInit, StreamCipher};
use serde_json::{json, Value};

use crate::gui::{Shared, UiState};

type AesCtr = ctr::Ctr128BE<Aes128>;

pub const FRAME_W: usize = 1280;
pub const FRAME_H: usize = 720;

#[derive(Clone, Debug)]
pub struct StreamInfo {
    pub index: i64,
    pub ssrc: u32,
    pub payload_type: u8,
    pub codec: String,
    pub key: [u8; 16],
    pub iv_mask: [u8; 16],
    pub width: u32,
    pub height: u32,
}

fn hex16(s: &str) -> Option<[u8; 16]> {
    if s.len() != 32 {
        return None;
    }
    let mut out = [0u8; 16];
    for i in 0..16 {
        out[i] = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

/// Pick the streams we can actually decode. H.264 is what Android phones send;
/// VP8 is what Chrome tab-mirroring sends. ffmpeg decodes both, but only H.264
/// has a depacketizer here.
pub fn parse_offer(offer: &Value) -> (Vec<StreamInfo>, Vec<i64>, Vec<u32>) {
    let mut picked = Vec::new();
    let mut indexes = Vec::new();
    let mut ssrcs = Vec::new();
    if let Some(streams) = offer["supportedStreams"].as_array() {
        for s in streams {
            let kind = s["type"].as_str().unwrap_or("");
            if kind != "video_source" {
                continue;
            }
            let codec = s["codecName"].as_str().unwrap_or("").to_lowercase();
            if codec != "h264" {
                continue;
            }
            let (Some(key), Some(iv)) = (
                hex16(s["aesKey"].as_str().unwrap_or("")),
                hex16(s["aesIvMask"].as_str().unwrap_or("")),
            ) else {
                continue;
            };
            let (mut w, mut h) = (1280u32, 720u32);
            if let Some(res) = s["resolutions"].as_array().and_then(|r| r.first()) {
                w = res["width"].as_u64().unwrap_or(1280) as u32;
                h = res["height"].as_u64().unwrap_or(720) as u32;
            }
            let ssrc = s["ssrc"].as_u64().unwrap_or(0) as u32;
            picked.push(StreamInfo {
                index: s["index"].as_i64().unwrap_or(0),
                ssrc,
                payload_type: s["rtpPayloadType"].as_u64().unwrap_or(96) as u8,
                codec,
                key,
                iv_mask: iv,
                width: w,
                height: h,
            });
            indexes.push(s["index"].as_i64().unwrap_or(0));
            // real devices answer with the sender's ssrc + 1 for their own RTCP
            ssrcs.push(ssrc.wrapping_add(1));
            break; // one video stream is enough
        }
    }
    (picked, indexes, ssrcs)
}

pub fn build_answer(seq_num: &Value, indexes: &[i64], ssrcs: &[u32], udp_port: u16) -> Value {
    json!({
        "type": "ANSWER",
        "seqNum": seq_num.clone(),
        "result": "ok",
        "answer": {
            "udpPort": udp_port,
            "sendIndexes": indexes,
            "ssrcs": ssrcs,
            "receiverRtcpEventLog": indexes,
            "constraints": {
                "audio": {"maxSampleRate": 48000, "maxChannels": 2},
                "video": {
                    "maxPixelsPerSecond": 1920u64 * 1080 * 60,
                    "maxDimensions": {"width": 1920, "height": 1080},
                    "minDimensions": {"width": 320, "height": 240},
                    "maxFrameRate": "60000/1000"
                }
            },
            "display": {
                "aspectRatio": "16:9",
                "scaling": "letterbox",
                "colorSpace": "bt709"
            }
        }
    })
}

fn ffmpeg_path() -> String {
    if let Ok(p) = std::env::var("CAST_FFMPEG") {
        return p;
    }
    // .deb layout: everything bundled under /usr/lib/instinct-cast
    let deb_path = "/usr/lib/instinct-cast/ffmpeg";
    if std::path::Path::new(deb_path).exists() {
        return deb_path.to_string();
    }
    // AppImage / portable layout: next to the binary
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            for cand in ["ffmpeg", "bin/ffmpeg"] {
                let p = dir.join(cand);
                if p.exists() {
                    return p.to_string_lossy().to_string();
                }
            }
        }
    }
    if std::path::Path::new("/opt/instinct/media/bin/ffmpeg").exists() {
        return "/opt/instinct/media/bin/ffmpeg".to_string();
    }
    "ffmpeg".to_string()
}

/// Directory holding the shared libraries bundled with ffmpeg, if any.
fn bundled_lib_dir(ffmpeg: &str) -> Option<std::path::PathBuf> {
    let p = std::path::Path::new(ffmpeg);
    let dir = p.parent()?;
    let candidate = dir.join("lib");
    if candidate.is_dir() {
        Some(candidate)
    } else {
        None
    }
}

/// Shared "latest decoded frame" slot between the decoder thread and the window.
pub type FrameSlot = Arc<Mutex<Option<Vec<u8>>>>;

fn spawn_decoder(slot: FrameSlot) -> Option<(Child, ChildStdin)> {
    let ff = ffmpeg_path();
    let mut cmd = Command::new(&ff);
    cmd.args([
            "-hide_banner",
            "-loglevel", "error",
            "-fflags", "nobuffer",
            "-flags", "low_delay",
            "-f", "h264",
            "-i", "pipe:0",
            "-vf", "scale=1280:720:force_original_aspect_ratio=decrease,pad=1280:720:(ow-iw)/2:(oh-ih)/2",
            "-pix_fmt", "rgba",
            "-f", "rawvideo",
            "pipe:1",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::from(
            std::fs::File::create("/tmp/cast-ffmpeg.log").unwrap_or_else(|_| {
                std::fs::File::open("/dev/null").unwrap()
            }),
        ));
    if let Some(libdir) = bundled_lib_dir(&ff) {
        cmd.env("LD_LIBRARY_PATH", libdir);
    }
    let mut child = cmd.spawn().ok()?;
    let stdin = child.stdin.take()?;
    let mut stdout = child.stdout.take()?;
    std::thread::spawn(move || {
        let size = FRAME_W * FRAME_H * 4;
        let mut buf = vec![0u8; size];
        let mut dumped = false;
        loop {
            match stdout.read_exact(&mut buf) {
                Ok(()) => {
                    if !dumped {
                        dumped = true;
                        dump_first_frame(&buf);
                    }
                    if let Ok(mut g) = slot.lock() {
                        *g = Some(buf.clone());
                    }
                }
                Err(_) => break,
            }
        }
    });
    Some((child, stdin))
}

/// Save the first decoded frame so a headless run can prove the video arrived.
fn dump_first_frame(rgba: &[u8]) {
    let raw = "/tmp/cast-first-frame.rgba";
    if std::fs::write(raw, rgba).is_err() {
        return;
    }
    let _ = Command::new(ffmpeg_path())
        .args([
            "-hide_banner", "-loglevel", "error", "-y",
            "-f", "rawvideo", "-pix_fmt", "rgba", "-s", "1280x720",
            "-i", raw,
            "-frames:v", "1",
            "/tmp/cast-first-frame.png",
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// Convert length-prefixed (AVCC) NAL units to Annex B, or pass Annex B through.
fn to_annex_b(buf: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(buf.len() + 64);
    let looks_annex_b = buf.len() > 4 && (buf[0] == 0 && buf[1] == 0 && (buf[2] == 1 || (buf[2] == 0 && buf[3] == 1)));
    if looks_annex_b {
        out.extend_from_slice(buf);
        return out;
    }
    let mut pos = 0usize;
    while pos + 4 <= buf.len() {
        let len = u32::from_be_bytes([buf[pos], buf[pos + 1], buf[pos + 2], buf[pos + 3]]) as usize;
        pos += 4;
        if len == 0 || pos + len > buf.len() {
            break;
        }
        out.extend_from_slice(&[0, 0, 0, 1]);
        out.extend_from_slice(&buf[pos..pos + len]);
        pos += len;
    }
    out
}

struct FrameBuf {
    frame_id: u32,
    max_packet: u16,
    parts: Vec<Option<Vec<u8>>>,
    filled: usize,
    first_seen: Instant,
}

pub fn start_session(
    stream: StreamInfo,
    slot: FrameSlot,
    status: Arc<Shared>,
    stop: Arc<AtomicBool>,
) -> Option<u16> {
    let socket = match UdpSocket::bind("0.0.0.0:0") {
        Ok(s) => s,
        Err(e) => {
            status.set(UiState::Error, format!("could not open a UDP port: {e}"));
            return None;
        }
    };
    let port = socket.local_addr().map(|a| a.port()).unwrap_or(0);
    let _ = socket.set_read_timeout(Some(Duration::from_millis(500)));

    let mut decoder = spawn_decoder(slot);
    if decoder.is_none() {
        status.set(UiState::Error, "ffmpeg not found - it is needed to decode the video");
    }

    std::thread::spawn(move || {
        let mut current: Option<FrameBuf> = None;
        let mut buf = vec![0u8; 65536];
        let mut last_data = Instant::now();
        let mut frames_ok = 0u64;
        let mut pkts = 0u64;
        let mut frames_seen = 0u64;
        let mut rtcp_addr: Option<std::net::SocketAddr> = None;
        let mut last_rtcp = Instant::now();
        loop {
            if stop.load(Ordering::Relaxed) {
                log_session_end();
                break;
            }
            match socket.recv_from(&mut buf) {
                Ok((n, addr)) => {
                    last_data = Instant::now();
                    rtcp_addr = Some(addr);
                    if n < 12 + 7 {
                        continue;
                    }
                    let pkt = &buf[..n];
                    let ssrc = u32::from_be_bytes([pkt[8], pkt[9], pkt[10], pkt[11]]);
                    if ssrc != stream.ssrc {
                        continue;
                    }
                    pkts += 1;
                    let pt = pkt[1] & 0x7f;
                    if pt != stream.payload_type {
                        continue;
                    }
                    let ts = u32::from_be_bytes([pkt[4], pkt[5], pkt[6], pkt[7]]);
                    let frame_id = ts >> 16;
                    let cast = &pkt[12..19];
                    // cast header: [0]=flags, [1]=frame id low 8, [2..4]=packet id,
                    // [4..6]=max packet id, [6]=referenced frame id low 8
                    let packet_id = u16::from_be_bytes([cast[2], cast[3]]);
                    let max_packet = u16::from_be_bytes([cast[4], cast[5]]);
                    let payload = &pkt[19..];

                    // bound the per-frame bookkeeping: a LAN attacker controls max_packet
                    if max_packet > 2000 {
                        continue;
                    }
                    let need_new = match &current {
                        Some(f) => f.frame_id != frame_id,
                        None => true,
                    };
                    if need_new {
                        current = Some(FrameBuf {
                            frame_id,
                            max_packet,
                            parts: vec![None; max_packet as usize + 1],
                            filled: 0,
                            first_seen: Instant::now(),
                        });
                    }
                    let f = current.as_mut().unwrap();
                    if (packet_id as usize) < f.parts.len() && f.parts[packet_id as usize].is_none() {
                        f.parts[packet_id as usize] = Some(payload.to_vec());
                        f.filled += 1;
                    }
                    let complete = f.filled == f.parts.len();
                    let stalled = f.first_seen.elapsed() > Duration::from_millis(300);
                    if complete || stalled {
                        let mut cipher_frame = Vec::new();
                        let mut got_any = false;
                        for p in &f.parts {
                            if let Some(d) = p {
                                cipher_frame.extend_from_slice(d);
                                got_any = true;
                            } else {
                                got_any = false;
                                break;
                            }
                        }
                        frames_seen += 1;
                        if got_any && complete {
                            // Cast Streaming: AES-128-CTR, nonce = zero block with the
                            // frame id's low 32 bits big-endian at bytes 8..12, XOR iv mask.
                            let mut nonce = [0u8; 16];
                            nonce[8..12].copy_from_slice(&f.frame_id.to_be_bytes());
                            for i in 0..16 {
                                nonce[i] ^= stream.iv_mask[i];
                            }
                            let mut plain = cipher_frame.clone();
                            let mut c = AesCtr::new(&stream.key.into(), &nonce.into());
                            c.apply_keystream(&mut plain);
                            let annex = to_annex_b(&plain);
                            if let Some((_, ref mut stdin)) = decoder {
                                if stdin.write_all(&annex).is_err() {
                                    decoder = None;
                                } else {
                                    let _ = stdin.flush();
                                    frames_ok += 1;
                                    if frames_ok <= 3 || frames_ok % 25 == 0 {
                                        eprintln!("[cast] decoded frame #{frames_ok} (packets={pkts}, frames_seen={frames_seen})");
                                    }
                                    if frames_ok == 1 {
                                        status.set(UiState::Connected, "screen received");
                                    }
                                }
                            }
                        }
                        current = None;
                    }
                }
                Err(_) => {
                    // timeout: report idle / dropped stream
                    if last_data.elapsed() > Duration::from_secs(4) {
                        status.set(UiState::Error, "the stream stopped (phone disconnected or network dropped)");
                    }
                }
            }
            // keep the sender happy with a periodic receiver report + keyframe request
            if let Some(addr) = rtcp_addr {
                if last_rtcp.elapsed() > Duration::from_secs(1) {
                    last_rtcp = Instant::now();
                    let _ = socket.send_to(&build_rtcp(stream.ssrc.wrapping_add(1), stream.ssrc), addr);
                }
            }
        }
        // release the decoder process when this session ends
        if let Some((mut child, _)) = decoder.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        log_session_end();
    });
    Some(port)
}

fn log_session_end() {
    eprintln!("[cast] session closed");
}

/// Minimal compound RTCP: receiver report + picture loss indication (keyframe request).
fn build_rtcp(receiver_ssrc: u32, sender_ssrc: u32) -> Vec<u8> {
    let mut rr = Vec::new();
    rr.push(0x80); // V=2, RC=0
    rr.push(201); // PT=RR
    rr.extend_from_slice(&[0, 0, 0, 6]); // length: 6 words after header
    rr.extend_from_slice(&receiver_ssrc.to_be_bytes());
    // one report block would go here; we send none
    let mut pli = Vec::new();
    pli.push(0x81); // V=2, FMT=1 (PLI)
    pli.push(206); // PT=PSFB
    pli.extend_from_slice(&[0, 0, 0, 2]);
    pli.extend_from_slice(&receiver_ssrc.to_be_bytes());
    pli.extend_from_slice(&sender_ssrc.to_be_bytes());
    let mut out = rr;
    out.extend_from_slice(&pli);
    out
}
