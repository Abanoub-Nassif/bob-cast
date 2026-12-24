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
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use aes::Aes128;
use ctr::cipher::{KeyIvInit, StreamCipher};
use serde_json::{json, Value};

use crate::gui::{Shared, UiState};

type AesCtr = ctr::Ctr128BE<Aes128>;

pub const FRAME_W: usize = 1280;
pub const FRAME_H: usize = 720;

static QUALITY: AtomicU32 = AtomicU32::new(0x3F80_0000);
static QUALITY_GEN: AtomicU32 = AtomicU32::new(0);

pub fn set_quality(scale: f32) {
    QUALITY.store(scale.clamp(0.25, 1.0).to_bits(), Ordering::Relaxed);
    QUALITY_GEN.fetch_add(1, Ordering::Relaxed);
}

pub fn quality() -> f32 {
    f32::from_bits(QUALITY.load(Ordering::Relaxed))
}

fn quality_gen() -> u32 {
    QUALITY_GEN.load(Ordering::Relaxed)
}

fn output_size() -> (usize, usize) {
    let s = quality();
    let w = ((FRAME_W as f32 * s) as usize).max(320) & !1;
    let h = ((FRAME_H as f32 * s) as usize).max(180) & !1;
    (w, h)
}

#[derive(Clone)]
pub struct Frame {
    pub width: usize,
    pub height: usize,
    pub rgba: Vec<u8>,
    /// monotonic: the UI redraws when this changes, not when the size changes
    pub serial: u64,
}

static FRAME_SERIAL: AtomicU64 = AtomicU64::new(1);

#[derive(Clone)]
pub struct StreamInfo {
    pub index: i64,
    pub ssrc: u32,
    pub payload_type: u8,
    pub codec: String,
    pub sample_rate: u32,
    pub channels: u16,
    pub key: [u8; 16],
    pub iv_mask: [u8; 16],
    pub width: u32,
    pub height: u32,
}

impl std::fmt::Debug for StreamInfo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // never print key or iv material
        f.debug_struct("StreamInfo")
            .field("index", &self.index)
            .field("ssrc", &self.ssrc)
            .field("payload_type", &self.payload_type)
            .field("codec", &self.codec)
            .field("sample_rate", &self.sample_rate)
            .field("channels", &self.channels)
            .field("key", &"<redacted>")
            .field("iv_mask", &"<redacted>")
            .field("width", &self.width)
            .field("height", &self.height)
            .finish()
    }
}

impl std::fmt::Debug for OfferPlan {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OfferPlan")
            .field("video", &self.video)
            .field("audio", &self.audio)
            .field("indexes", &self.indexes)
            .field("ssrcs", &self.ssrcs)
            .finish()
    }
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

/// One media stream from the offer: what we need to receive and decrypt it.
#[derive(Clone, Default)]
pub struct OfferPlan {
    pub video: Option<StreamInfo>,
    pub audio: Option<StreamInfo>,
    /// stream indexes we accept; the sender only sends those
    pub indexes: Vec<i64>,
    /// our own RTCP ssrc per accepted stream
    pub ssrcs: Vec<u32>,
}

/// Pick the streams we can actually decode. H.264 is what Android phones send;
/// VP8 is what Chrome tab-mirroring sends. ffmpeg decodes both, but only H.264
/// has a depacketizer here. Audio is opus on Android, aac on some senders.
pub fn parse_offer(offer: &Value) -> OfferPlan {
    let mut plan = OfferPlan::default();
    let Some(streams) = offer["supportedStreams"].as_array() else {
        return plan;
    };
    for s in streams {
        let kind = s["type"].as_str().unwrap_or("");
        let codec = s["codecName"].as_str().unwrap_or("").to_lowercase();
        let is_video = kind == "video_source" && codec == "h264";
        let is_audio = kind == "audio_source" && (codec == "opus" || codec == "aac");
        if !is_video && !is_audio {
            continue;
        }
        if (is_video && plan.video.is_some()) || (is_audio && plan.audio.is_some()) {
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
        let info = StreamInfo {
            index: s["index"].as_i64().unwrap_or(0),
            ssrc,
            payload_type: s["rtpPayloadType"]
                .as_u64()
                .unwrap_or(if is_video { 96 } else { 97 }) as u8,
            codec: codec.clone(),
            sample_rate: s["sampleRate"].as_u64().unwrap_or(48000) as u32,
            channels: s["channels"].as_u64().unwrap_or(2) as u16,
            key,
            iv_mask: iv,
            width: if is_video { w } else { 0 },
            height: if is_video { h } else { 0 },
        };
        plan.indexes.push(info.index);
        // real devices answer with the sender's ssrc + 1 for their own RTCP
        plan.ssrcs.push(ssrc.wrapping_add(1));
        if is_video {
            plan.video = Some(info);
        } else {
            plan.audio = Some(info);
        }
    }
    plan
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
                    "maxPixelsPerSecond": 1280u64 * 720 * 30,
                    "maxDimensions": {"width": 1280, "height": 720},
                    "minDimensions": {"width": 320, "height": 240},
                    "maxFrameRate": "30000/1000"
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

pub(crate) fn ffmpeg_path() -> String {
    if let Ok(p) = std::env::var("CAST_FFMPEG") {
        return p;
    }
    // .deb layout: everything bundled under /usr/lib/bob-cast
    let deb_path = "/usr/lib/bob-cast/ffmpeg";
    if std::path::Path::new(deb_path).exists() {
        return deb_path.to_string();
    }
    // no "next to the binary" lookup: that directory can be user-writable
    if std::path::Path::new("/opt/instinct/media/bin/ffmpeg").exists() {
        return "/opt/instinct/media/bin/ffmpeg".to_string();
    }
    // never fall back to $PATH: the decoder is the one shipped in the package
    "/usr/lib/bob-cast/ffmpeg".to_string()
}

/// Directory holding the shared libraries bundled with ffmpeg, if any.
pub(crate) fn bundled_lib_dir(ffmpeg: &str) -> Option<std::path::PathBuf> {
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
pub type FrameSlot = Arc<Mutex<Option<Frame>>>;

fn spawn_decoder(slot: FrameSlot) -> Option<(Child, ChildStdin)> {
    let ff = ffmpeg_path();
    let (out_w, out_h) = output_size();
    let filter = format!(
        "scale={w}:{h}:force_original_aspect_ratio=decrease,pad={w}:{h}:(ow-iw)/2:(oh-ih)/2",
        w = out_w,
        h = out_h
    );
    let mut cmd = Command::new(&ff);
    cmd.args([
            "-hide_banner",
            "-loglevel", "error",
            "-fflags", "nobuffer",
            "-flags", "low_delay",
            "-f", "h264",
            "-i", "pipe:0",
            "-vf", &filter,
            "-pix_fmt", "rgba",
            "-f", "rawvideo",
            "pipe:1",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    if let Some(libdir) = bundled_lib_dir(&ff) {
        cmd.env("LD_LIBRARY_PATH", libdir);
    }
    let mut child = cmd.spawn().ok()?;
    let stdin = child.stdin.take()?;
    let mut stdout = child.stdout.take()?;
    std::thread::spawn(move || {
        let size = out_w * out_h * 4;
        let mut buf = vec![0u8; size];
        loop {
            match stdout.read_exact(&mut buf) {
                Ok(()) => {
                    if let Ok(mut g) = slot.lock() {
                        *g = Some(Frame {
                            width: out_w,
                            height: out_h,
                            rgba: buf.clone(),
                            serial: FRAME_SERIAL.fetch_add(1, Ordering::Relaxed),
                        });
                    }
                }
                Err(_) => break,
            }
        }
    });
    Some((child, stdin))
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

struct AudioBuf {
    frame_id: u32,
    parts: Vec<Option<Vec<u8>>>,
    filled: usize,
}

/// AES-128-CTR as Cast Streaming does it: nonce = a zero block with the frame
/// id's low 32 bits big-endian at bytes 8..12, XORed with the stream's iv mask.
fn decrypt_frame(key: &[u8; 16], iv_mask: &[u8; 16], frame_id: u32, cipher: &[u8]) -> Vec<u8> {
    let mut nonce = [0u8; 16];
    nonce[8..12].copy_from_slice(&frame_id.to_be_bytes());
    for i in 0..16 {
        nonce[i] ^= iv_mask[i];
    }
    let mut plain = cipher.to_vec();
    let mut c = AesCtr::new(&(*key).into(), &nonce.into());
    c.apply_keystream(&mut plain);
    plain
}

pub fn start_session(
    stream: StreamInfo,
    audio_stream: Option<StreamInfo>,
    slot: FrameSlot,
    status: Arc<Shared>,
    stop: Arc<AtomicBool>,
    peer_ip: Option<std::net::IpAddr>,
) -> Option<u16> {
    let socket = match UdpSocket::bind("0.0.0.0:0") {
        Ok(s) => s,
        Err(e) => {
            status.set(UiState::Error, format!("مش قادر أفتح منفذ الشبكة: {e}"));
            return None;
        }
    };
    let port = socket.local_addr().map(|a| a.port()).unwrap_or(0);
    let _ = socket.set_read_timeout(Some(Duration::from_millis(150)));

    let mut decoder = spawn_decoder(slot.clone());
    if decoder.is_none() {
        status.set(UiState::Error, "مش لاقي مشغل الفيديو (ffmpeg) جوه البرنامج");
    }

    // audio is optional: no output device must not stop the picture
    let audio_player = match &audio_stream {
        Some(a) => {
            let p = crate::audio::start(&a.codec, a.sample_rate, a.channels);
            match &p {
                Some(player) => eprintln!(
                    "[cast] audio: {} ssrc={} pt={} {} Hz -> output {} Hz",
                    a.codec, a.ssrc, a.payload_type, a.sample_rate, player.device_rate
                ),
                None => eprintln!("[cast] audio offered but no output device is available"),
            }
            p
        }
        None => None,
    };
    if let Ok(mut g) = status.audio_active.lock() {
        *g = false;
    }

    std::thread::spawn(move || {
        let mut current: Option<FrameBuf> = None;
        let mut audio_cur: Option<AudioBuf> = None;
        let mut audio_frames = 0u64;
        let mut buf = vec![0u8; 65536];
        let mut last_data = Instant::now();
        let mut frames_ok = 0u64;
        let mut my_gen = quality_gen();
        let mut pkts = 0u64;
        let mut frames_seen = 0u64;
        let mut rtcp_addr: Option<std::net::SocketAddr> = None;
        let mut last_rtcp = Instant::now();
        let mut lost_since_rtcp = 0u32;
        loop {
            if stop.load(Ordering::Relaxed) {
                log_session_end();
                break;
            }
            if my_gen != quality_gen() {
                my_gen = quality_gen();
                if let Some((mut child, _)) = decoder.take() {
                    let _ = child.kill();
                    let _ = child.wait();
                }
                if let Ok(mut g) = slot.lock() {
                    *g = None;
                }
                decoder = spawn_decoder(slot.clone());
            }
            match socket.recv_from(&mut buf) {
                Ok((n, addr)) => {
                    // the media socket is open to the LAN: only the device that
                    // controls this session may feed it
                    if let Some(ip) = peer_ip {
                        if addr.ip() != ip {
                            continue;
                        }
                    }
                    last_data = Instant::now();
                    rtcp_addr = Some(addr);
                    if n < 12 + 7 {
                        continue;
                    }
                    let pkt = &buf[..n];
                    let ssrc = u32::from_be_bytes([pkt[8], pkt[9], pkt[10], pkt[11]]);
                    let pt = pkt[1] & 0x7f;

                    // ---------------- audio stream (its own ssrc and key)
                    if let Some(a) = &audio_stream {
                        if ssrc == a.ssrc && pt == a.payload_type {
                            let ts = u32::from_be_bytes([pkt[4], pkt[5], pkt[6], pkt[7]]);
                            let frame_id = ts >> 16;
                            let cast = &pkt[12..19];
                            let packet_id = u16::from_be_bytes([cast[2], cast[3]]);
                            let max_packet = u16::from_be_bytes([cast[4], cast[5]]);
                            let payload = &pkt[19..];
                            if max_packet > 64 {
                                continue;
                            }
                            let need_new = match &audio_cur {
                                Some(f) => f.frame_id != frame_id,
                                None => true,
                            };
                            if need_new {
                                audio_cur = Some(AudioBuf {
                                    frame_id,
                                    parts: vec![None; max_packet as usize + 1],
                                    filled: 0,
                                });
                            }
                            let f = audio_cur.as_mut().unwrap();
                            if (packet_id as usize) < f.parts.len()
                                && f.parts[packet_id as usize].is_none()
                            {
                                f.parts[packet_id as usize] = Some(payload.to_vec());
                                f.filled += 1;
                            }
                            if f.filled == f.parts.len() {
                                let mut cipher = Vec::new();
                                let mut ok = true;
                                for p in &f.parts {
                                    match p {
                                        Some(d) => cipher.extend_from_slice(d),
                                        None => {
                                            ok = false;
                                            break;
                                        }
                                    }
                                }
                                let fid = f.frame_id;
                                audio_cur = None;
                                if ok && audio_player.is_some() {
                                    let plain = decrypt_frame(&a.key, &a.iv_mask, fid, &cipher);
                                    crate::audio::push_packet(&plain);
                                    audio_frames += 1;
                                    if audio_frames == 1 {
                                        if let Ok(mut g) = status.audio_active.lock() {
                                            *g = true;
                                        }
                                        eprintln!(
                                            "[cast] first audio frame ({} bytes, {} packets)",
                                            plain.len(),
                                            cipher.len()
                                        );
                                    }
                                }
                            }
                            continue;
                        }
                    }

                    if ssrc != stream.ssrc {
                        continue;
                    }
                    pkts += 1;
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
                    if max_packet > 400 || (max_packet as usize + 1) * 1024 > 4 * 1024 * 1024 {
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
                            let plain =
                                decrypt_frame(&stream.key, &stream.iv_mask, f.frame_id, &cipher_frame);
                            let annex = to_annex_b(&plain);
                            if let Some((_, ref mut stdin)) = decoder {
                                if stdin.write_all(&annex).is_err() {
                                    decoder = None;
                                } else {
                                    let _ = stdin.flush();
                                    frames_ok += 1;
                                    if frames_ok <= 3 || frames_ok % 25 == 0 {
                                        eprintln!("[cast] decoded frame #{frames_ok} (packets={pkts}, frames_seen={frames_seen}, audio={audio_frames})");
                                    }
                                    status.set(UiState::Connected, "الشاشة وصلت");
                                }
                            }
                        }
                        current = None;
                    }
                }
                Err(_) => {
                    // timeout: report idle, then give the session up entirely so
                    // its socket, thread and decoder process are released
                    let idle = last_data.elapsed();
                    if idle > Duration::from_secs(4) {
                        status.set(UiState::Error, "البث وقف — الموبايل فصل أو الشبكة قطعت");
                    }
                    if idle > Duration::from_secs(10) {
                        eprintln!("[cast] no media for 10s, closing the session");
                        break;
                    }
                }
            }
            // keep the sender happy with a periodic receiver report + keyframe request
            if let Some(addr) = rtcp_addr {
                if last_rtcp.elapsed() > Duration::from_secs(1) {
                    last_rtcp = Instant::now();
                    // a keyframe request every second just wastes bandwidth: ask
                    // for one only after a frame actually went missing
                    let want_pli = lost_since_rtcp > 0;
                    lost_since_rtcp = 0;
                    let _ = socket.send_to(
                        &build_rtcp(stream.ssrc.wrapping_add(1), stream.ssrc, want_pli),
                        addr,
                    );
                }
            }
        }
        // release the decoder process and the audio device when this session ends
        crate::audio::stop();
        if let Ok(mut g) = status.audio_active.lock() {
            *g = false;
        }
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

/// Minimal RTCP: a receiver report, plus a picture loss indication (keyframe
/// request) only when `want_keyframe` is set.
fn build_rtcp(receiver_ssrc: u32, sender_ssrc: u32, want_keyframe: bool) -> Vec<u8> {
    let mut rr = Vec::new();
    rr.push(0x80); // V=2, RC=0
    rr.push(201); // PT=RR
    rr.extend_from_slice(&[0x00, 0x01]); // length: 1 word after the header (8 bytes total)
    rr.extend_from_slice(&receiver_ssrc.to_be_bytes());
    // one report block would go here; we send none
    let mut pli = Vec::new();
    pli.push(0x81); // V=2, FMT=1 (PLI)
    pli.push(206); // PT=PSFB
    pli.extend_from_slice(&[0x00, 0x02]); // length: 2 words after the header (12 bytes total)
    pli.extend_from_slice(&receiver_ssrc.to_be_bytes());
    pli.extend_from_slice(&sender_ssrc.to_be_bytes());
    let mut out = rr;
    if want_keyframe {
        out.extend_from_slice(&pli);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn stream(kind: &str, codec: &str, index: i64, ssrc: u64) -> serde_json::Value {
        json!({
            "index": index,
            "type": kind,
            "codecName": codec,
            "rtpPayloadType": 96u64,
            "ssrc": ssrc,
            "aesKey": "00112233445566778899aabbccddeeff",
            "aesIvMask": "ffeeddccbbaa99887766554433221100",
            "resolutions": [{"width": 1280, "height": 720}]
        })
    }

    #[test]
    fn offer_takes_h264_video_and_opus_audio() {
        let offer = json!({"supportedStreams": [
            stream("video_source", "h264", 0, 111),
            stream("audio_source", "opus", 1, 222),
        ]});
        let plan = parse_offer(&offer);
        assert_eq!(plan.video.as_ref().unwrap().codec, "h264");
        assert_eq!(plan.video.as_ref().unwrap().ssrc, 111);
        assert_eq!(plan.audio.as_ref().unwrap().codec, "opus");
        assert_eq!(plan.indexes, vec![0, 1]);
        // the receiver's own RTCP ssrc is the sender's plus one
        assert_eq!(plan.ssrcs, vec![112, 223]);
    }

    #[test]
    fn offer_with_only_vp8_is_rejected() {
        let offer = json!({"supportedStreams": [stream("video_source", "vp8", 0, 5)]});
        let plan = parse_offer(&offer);
        assert!(plan.video.is_none(), "vp8 is not decodable here");
        assert!(plan.indexes.is_empty());
    }

    #[test]
    fn offer_without_key_material_is_skipped() {
        let mut s = stream("video_source", "h264", 0, 9);
        s["aesKey"] = json!("too-short");
        let plan = parse_offer(&json!({"supportedStreams": [s]}));
        assert!(plan.video.is_none());
    }

    #[test]
    fn annex_b_is_passed_through_and_avcc_is_converted() {
        let annex = vec![0, 0, 0, 1, 0x65, 0x11, 0x22];
        assert_eq!(to_annex_b(&annex), annex);
        // one AVCC sample: length 3 then three bytes
        let avcc = vec![0, 0, 0, 3, 0x41, 0xaa, 0xbb];
        assert_eq!(to_annex_b(&avcc), vec![0, 0, 0, 1, 0x41, 0xaa, 0xbb]);
    }

    #[test]
    fn rtcp_report_length_is_one_word() {
        let pkt = build_rtcp(1, 2, false);
        assert_eq!(&pkt[..4], &[0x80, 201, 0x00, 0x01]);
        // without a loss the packet is a lone receiver report: 8 bytes, 1 word
        assert_eq!(pkt.len(), 8);
        let with_pli = build_rtcp(1, 2, true);
        assert_eq!(&with_pli[8..12], &[0x81, 206, 0x00, 0x02]);
        let with_pli = build_rtcp(1, 2, true);
        assert!(with_pli.len() > pkt.len());
    }

    #[test]
    fn frame_crypto_roundtrip() {
        let key = [7u8; 16];
        let iv = [9u8; 16];
        let plain = b"hello cast streaming".to_vec();
        let mut cipher = plain.clone();
        let nonce = {
            let mut n = [0u8; 16];
            n[8..12].copy_from_slice(&42u32.to_be_bytes());
            for i in 0..16 {
                n[i] ^= iv[i];
            }
            n
        };
        let mut c = AesCtr::new(&key.into(), &nonce.into());
        c.apply_keystream(&mut cipher);
        assert_ne!(cipher, plain);
        assert_eq!(decrypt_frame(&key, &iv, 42, &cipher), plain);
    }
}
