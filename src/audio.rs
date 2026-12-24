//! Audio: decode the stream's audio track and play it on the default output.
//!
//! The cast offer carries a second stream (`audio_source`, opus or aac) with its
//! own ssrc and AES key. caststream decrypts its RTP packets and hands us the
//! elementary packets here; we wrap them in the container ffmpeg needs (Ogg for
//! opus, ADTS for aac), pipe them into the bundled ffmpeg, and push the PCM it
//! decodes into a ring buffer that cpal plays on the default output device.
//!
//! Everything is best effort: if there is no audio device the video keeps
//! playing and the UI simply shows the audio row as unavailable.

use std::collections::VecDeque;
use std::io::{Read, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

static MUTED: AtomicBool = AtomicBool::new(false);
static PLAYER: Mutex<Option<Arc<Player>>> = Mutex::new(None);

pub fn set_muted(m: bool) {
    MUTED.store(m, Ordering::Relaxed);
}

pub fn is_muted() -> bool {
    MUTED.load(Ordering::Relaxed)
}

/// Shared state between the packet path, the ffmpeg reader and the audio device.
pub struct Player {
    tx: SyncSender<Vec<u8>>,
    pcm: Arc<Mutex<VecDeque<i16>>>,
    stop: Arc<AtomicBool>,
    pub packets: Arc<AtomicU64>,
    pub samples: Arc<AtomicU64>,
    pub codec: String,
    pub device_rate: u32,
}

/// Start (or restart) the audio path for `codec` ("opus" or "aac").
pub fn start(codec: &str, sample_rate: u32, channels: u16) -> Option<Arc<Player>> {
    stop();
    let codec = codec.to_lowercase();
    if codec != "opus" && codec != "aac" {
        eprintln!("[audio] unsupported codec {codec}");
        return None;
    }
    let pcm = Arc::new(Mutex::new(VecDeque::<i16>::with_capacity(48000 * 4)));
    let stop = Arc::new(AtomicBool::new(false));
    let (tx, rx) = sync_channel::<Vec<u8>>(64);
    let packets = Arc::new(AtomicU64::new(0));
    let samples = Arc::new(AtomicU64::new(0));

    // The output device is created on the worker thread: a cpal Stream is not
    // guaranteed to be Send, so it must never leave the thread that built it.
    let thread_codec = codec.clone();
    let thread_pcm = pcm.clone();
    let thread_stop = stop.clone();
    let thread_packets = packets.clone();
    let thread_samples = samples.clone();
    let (rate_tx, rate_rx) = std::sync::mpsc::channel::<u32>();
    std::thread::spawn(move || {
        run_audio_thread(
            thread_codec,
            sample_rate,
            channels,
            rx,
            thread_pcm,
            thread_stop,
            thread_packets,
            thread_samples,
            rate_tx,
        );
    });
    let device_rate = rate_rx.recv_timeout(Duration::from_secs(3)).unwrap_or(0);
    if device_rate == 0 {
        return None;
    }

    let player = Arc::new(Player {
        tx,
        pcm,
        stop,
        packets,
        samples,
        codec,
        device_rate,
    });
    if let Ok(mut g) = PLAYER.lock() {
        *g = Some(player.clone());
    }
    Some(player)
}

pub fn stop() {
    if let Ok(mut g) = PLAYER.lock() {
        if let Some(p) = g.take() {
            p.stop.store(true, Ordering::Relaxed);
        }
    }
}

pub fn is_running() -> bool {
    PLAYER.lock().map(|g| g.is_some()).unwrap_or(false)
}

/// Hand one decrypted audio frame (a whole opus/aac packet) to the decoder.
pub fn push_packet(packet: &[u8]) {
    if packet.is_empty() {
        return;
    }
    let player = match PLAYER.lock() {
        Ok(g) => match g.as_ref() {
            Some(p) => p.clone(),
            None => return,
        },
        Err(_) => return,
    };
    if player.stop.load(Ordering::Relaxed) {
        return;
    }
    // try_send: dropping audio beats stalling the video pipeline
    if player.tx.try_send(packet.to_vec()).is_ok() {
        player.packets.fetch_add(1, Ordering::Relaxed);
    }
}

// ------------------------------------------------------------------ worker

#[allow(clippy::too_many_arguments)]
fn run_audio_thread(
    codec: String,
    sample_rate: u32,
    channels: u16,
    rx: Receiver<Vec<u8>>,
    pcm: Arc<Mutex<VecDeque<i16>>>,
    stop: Arc<AtomicBool>,
    packets: Arc<AtomicU64>,
    samples: Arc<AtomicU64>,
    rate_tx: std::sync::mpsc::Sender<u32>,
) {
    // 1. output device (may fail: headless machine, no sound card)
    let sink = match open_sink(&pcm, &stop) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("[audio] no output device: {e}");
            let _ = rate_tx.send(0);
            return;
        }
    };
    let rate = sink.rate;
    let _ = rate_tx.send(rate);

    // 2. decoder: bundled ffmpeg turns the packet stream into s16le stereo PCM
    let (mut child, stdin) = match spawn_decoder(&codec, sample_rate, channels, rate) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("[audio] ffmpeg failed: {e}");
            return;
        }
    };
    let mut stdin = stdin;
    if let Some(stdout) = child.stdout.take() {
        let pcm = pcm.clone();
        let samples = samples.clone();
        let stop = stop.clone();
        std::thread::spawn(move || {
            let mut stdout = stdout;
            let mut buf = vec![0u8; 4096];
            loop {
                match stdout.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        let mut g = match pcm.lock() {
                            Ok(g) => g,
                            Err(_) => break,
                        };
                        for c in buf[..n].chunks_exact(2) {
                            g.push_back(i16::from_le_bytes([c[0], c[1]]));
                        }
                        // keep at most ~1.5s buffered; drop the oldest on overflow
                        let cap = (rate as usize) * 2 * 3 / 2;
                        while g.len() > cap {
                            g.pop_front();
                        }
                        samples.fetch_add((n / 4) as u64, Ordering::Relaxed);
                    }
                    Err(_) => break,
                }
                if stop.load(Ordering::Relaxed) {
                    break;
                }
            }
        });
    }

    // 3. packet -> container -> ffmpeg stdin
    let mut ogg = OggState::new();
    while !stop.load(Ordering::Relaxed) {
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(pkt) => {
                let wrapped = if codec == "opus" {
                    ogg.wrap_opus(&pkt)
                } else {
                    wrap_adts(&pkt, sample_rate, channels)
                };
                if stdin.write_all(&wrapped).is_err() || stdin.flush().is_err() {
                    eprintln!("[audio] decoder pipe closed");
                    break;
                }
                if packets.load(Ordering::Relaxed) == 1 || packets.load(Ordering::Relaxed) % 500 == 0 {
                    eprintln!(
                        "[audio] packets={} pcm_samples={}",
                        packets.load(Ordering::Relaxed),
                        samples.load(Ordering::Relaxed)
                    );
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    drop(stdin);
    let _ = child.kill();
    let _ = child.wait();
    drop(sink);
    eprintln!("[audio] stopped");
}

struct Sink {
    rate: u32,
    // kept alive for the lifetime of the audio thread
    _stream: Option<cpal::Stream>,
}

/// Open the default output. `CAST_AUDIO_SINK=file:/path` writes the PCM to a
/// file instead of playing it, so the pipeline can be checked on a headless box.
fn open_sink(pcm: &Arc<Mutex<VecDeque<i16>>>, stop: &Arc<AtomicBool>) -> Result<Sink, String> {
    if let Ok(spec) = std::env::var("CAST_AUDIO_SINK") {
        if let Some(path) = spec.strip_prefix("file:") {
            let path = path.to_string();
            let pcm = pcm.clone();
            let stop = stop.clone();
            std::thread::spawn(move || {
                let mut f = std::fs::File::create(&path).ok();
                loop {
                    if stop.load(Ordering::Relaxed) {
                        break;
                    }
                    {
                        let mut g = match pcm.lock() {
                            Ok(g) => g,
                            Err(_) => break,
                        };
                        if !g.is_empty() {
                            let mut bytes = Vec::with_capacity(g.len() * 2);
                            for s in g.iter() {
                                bytes.extend_from_slice(&s.to_le_bytes());
                            }
                            g.clear();
                            if let Some(f) = f.as_mut() {
                                let _ = f.write_all(&bytes);
                            }
                        }
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
            });
            return Ok(Sink {
                rate: 48000,
                _stream: None,
            });
        }
    }

    let host = cpal::default_host();
    let device = host
        .default_output_device()
        .ok_or_else(|| "no default output device".to_string())?;
    let supported = device
        .default_output_config()
        .map_err(|e| format!("no output config: {e}"))?;
    let format = supported.sample_format();
    let config: cpal::StreamConfig = supported.config();
    let rate = config.sample_rate;
    let out_ch = config.channels as usize;
    let pcm = pcm.clone();
    let stream = build_stream(&device, &config, format, out_ch, pcm)?;
    stream.play().map_err(|e| format!("play: {e}"))?;
    Ok(Sink {
        rate,
        _stream: Some(stream),
    })
}

fn build_stream(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    format: cpal::SampleFormat,
    out_ch: usize,
    pcm: Arc<Mutex<VecDeque<i16>>>,
) -> Result<cpal::Stream, String> {
    macro_rules! mk {
        ($t:ty) => {
            build_typed::<$t>(device, config, out_ch, pcm)
        };
    }
    match format {
        cpal::SampleFormat::F32 => mk!(f32),
        cpal::SampleFormat::F64 => mk!(f64),
        cpal::SampleFormat::I16 => mk!(i16),
        cpal::SampleFormat::I32 => mk!(i32),
        cpal::SampleFormat::U16 => mk!(u16),
        cpal::SampleFormat::U8 => mk!(u8),
        other => Err(format!("unsupported sample format {other:?}")),
    }
}

fn build_typed<T>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    out_ch: usize,
    pcm: Arc<Mutex<VecDeque<i16>>>,
) -> Result<cpal::Stream, String>
where
    T: cpal::SizedSample + cpal::FromSample<f32>,
{
    let err_fn = |e| eprintln!("[audio] output error: {e}");
    let mut zero_frames: u64 = 0;
    device
        .build_output_stream(
            config.clone(),
            move |data: &mut [T], _| {
                let muted = MUTED.load(Ordering::Relaxed);
                let mut g = match pcm.lock() {
                    Ok(g) => g,
                    Err(_) => {
                        for s in data.iter_mut() {
                            *s = T::from_sample(0.0f32);
                        }
                        return;
                    }
                };
                let frames = data.len() / out_ch.max(1);
                for f in 0..frames {
                    let l = g.pop_front();
                    let r = g.pop_front().or(l);
                    let (l, r) = match (l, r) {
                        (Some(l), Some(r)) => (l as f32 / 32768.0, r as f32 / 32768.0),
                        _ => {
                            zero_frames += 1;
                            (0.0, 0.0)
                        }
                    };
                    let base = f * out_ch;
                    match out_ch {
                        1 => data[base] = T::from_sample((l + r) * 0.5),
                        _ => {
                            data[base] = T::from_sample(if muted { 0.0 } else { l });
                            data[base + 1] = T::from_sample(if muted { 0.0 } else { r });
                            for c in 2..out_ch {
                                data[base + c] = T::from_sample(0.0f32);
                            }
                        }
                    }
                }
                if muted && out_ch == 1 {
                    for s in data.iter_mut() {
                        *s = T::from_sample(0.0f32);
                    }
                }
            },
            err_fn,
            None,
        )
        .map_err(|e| format!("build stream: {e}"))
}

fn spawn_decoder(
    codec: &str,
    sample_rate: u32,
    channels: u16,
    out_rate: u32,
) -> Result<(Child, ChildStdin), String> {
    let ff = crate::caststream::ffmpeg_path();
    let in_format = if codec == "opus" { "ogg" } else { "aac" };
    let _ = (sample_rate, channels);
    let mut cmd = Command::new(&ff);
    cmd.args([
        "-hide_banner",
        "-loglevel", "error",
        "-fflags", "nobuffer",
        "-f", in_format,
        "-i", "pipe:0",
        "-ac", "2",
        "-ar", &out_rate.to_string(),
        "-f", "s16le",
        "pipe:1",
    ])
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .stderr(Stdio::from(
        std::fs::File::create("/tmp/cast-audio-ffmpeg.log")
            .unwrap_or_else(|_| std::fs::File::open("/dev/null").unwrap()),
    ));
    if let Some(libdir) = crate::caststream::bundled_lib_dir(&ff) {
        cmd.env("LD_LIBRARY_PATH", libdir);
    }
    let mut child = cmd.spawn().map_err(|e| format!("spawn {ff}: {e}"))?;
    let stdin = child.stdin.take().ok_or("no stdin")?;
    Ok((child, stdin))
}

// ------------------------------------------------------------ opus / ogg

struct OggState {
    serial: u32,
    seq: u32,
    granule: u64,
    started: bool,
}

impl OggState {
    fn new() -> Self {
        OggState {
            serial: 0x1CA5_7000,
            seq: 0,
            granule: 0,
            started: false,
        }
    }

    /// Ogg page carrying one whole packet (RFC 3533).
    fn page(&mut self, header_type: u8, granule: u64, packet: &[u8]) -> Vec<u8> {
        let mut segs: Vec<u8> = Vec::new();
        let mut body: Vec<u8> = Vec::with_capacity(packet.len());
        let mut off = 0usize;
        loop {
            let rem = packet.len() - off;
            let n = rem.min(255);
            segs.push(n as u8);
            body.extend_from_slice(&packet[off..off + n]);
            off += n;
            if n < 255 {
                break;
            }
            if off == packet.len() {
                segs.push(0);
                break;
            }
        }
        let mut out = Vec::with_capacity(27 + segs.len() + body.len());
        out.extend_from_slice(b"OggS");
        out.push(0);
        out.push(header_type);
        out.extend_from_slice(&granule.to_le_bytes());
        out.extend_from_slice(&self.serial.to_le_bytes());
        out.extend_from_slice(&self.seq.to_le_bytes());
        out.extend_from_slice(&[0, 0, 0, 0]);
        out.push(segs.len() as u8);
        out.extend_from_slice(&segs);
        out.extend_from_slice(&body);
        let crc = ogg_crc(&out);
        out[22..26].copy_from_slice(&crc.to_le_bytes());
        self.seq = self.seq.wrapping_add(1);
        out
    }

    fn wrap_opus(&mut self, packet: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        if !self.started {
            self.started = true;
            // OpusHead: version 1, 2 channels, pre-skip 312, 48 kHz input
            let mut head = Vec::new();
            head.extend_from_slice(b"OpusHead");
            head.push(1);
            head.push(2);
            head.extend_from_slice(&312u16.to_le_bytes());
            head.extend_from_slice(&48000u32.to_le_bytes());
            head.extend_from_slice(&0i16.to_le_bytes());
            head.push(0);
            out.extend_from_slice(&self.page(0x02, 0, &head));
            // OpusTags with an empty comment list
            let mut tags = Vec::new();
            tags.extend_from_slice(b"OpusTags");
            tags.extend_from_slice(&4u32.to_le_bytes());
            tags.extend_from_slice(b"inst");
            tags.extend_from_slice(&0u32.to_le_bytes());
            out.extend_from_slice(&self.page(0x00, 0, &tags));
        }
        self.granule += opus_samples(packet);
        out.extend_from_slice(&self.page(0x00, self.granule, packet));
        out
    }
}

/// Samples (at 48 kHz) an opus packet decodes to, from its TOC byte.
fn opus_samples(packet: &[u8]) -> u64 {
    let Some(&toc) = packet.first() else {
        return 960;
    };
    let config = toc >> 3;
    let frame_us: u64 = if config < 12 {
        [10000, 20000, 40000, 60000][(config & 3) as usize]
    } else if config < 16 {
        [10000, 20000][(config & 1) as usize]
    } else {
        [2500, 5000, 10000, 20000][(config & 3) as usize]
    };
    let frames: u64 = match toc & 3 {
        0 => 1,
        1 | 2 => 2,
        _ => ((toc >> 2) & 0x3F) as u64,
    };
    frame_us * frames * 48 / 1000
}

fn ogg_crc(data: &[u8]) -> u32 {
    let mut crc: u32 = 0;
    for &b in data {
        crc ^= (b as u32) << 24;
        for _ in 0..8 {
            crc = if crc & 0x8000_0000 != 0 {
                (crc << 1) ^ 0x04C1_1DB7
            } else {
                crc << 1
            };
        }
    }
    crc
}

// ------------------------------------------------------------------- aac

fn wrap_adts(packet: &[u8], sample_rate: u32, channels: u16) -> Vec<u8> {
    // some senders already frame with ADTS; pass those through untouched
    if packet.len() > 7 && packet[0] == 0xFF && (packet[1] & 0xF6) == 0xF0 {
        return packet.to_vec();
    }
    const RATES: [u32; 13] = [
        96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000, 7350,
    ];
    let sf_index = RATES
        .iter()
        .position(|&r| r == sample_rate)
        .unwrap_or(3) as u8;
    let ch = channels.clamp(1, 7) as u8;
    let frame_len = packet.len() + 7;
    let mut out = Vec::with_capacity(frame_len);
    out.push(0xFF);
    out.push(0xF1); // MPEG-4, layer 0, no CRC
    out.push((1 << 6) | (sf_index << 2) | (ch >> 2)); // AAC LC
    out.push(((ch & 3) << 6) | ((frame_len >> 11) as u8 & 3));
    out.push(((frame_len >> 3) & 0xFF) as u8);
    out.push((((frame_len & 7) as u8) << 5) | 0x1F);
    out.push(0xFC);
    out.extend_from_slice(packet);
    out
}
