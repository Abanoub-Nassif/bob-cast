use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Write};
use std::net::{IpAddr, TcpListener, TcpStream};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use mdns_sd::{ServiceDaemon, ServiceInfo};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::{ServerConfig, ServerConnection, StreamOwned};
use serde_json::{json, Value};

mod audio;
mod caststream;
mod gui;
mod text;

const NS_DEVICEAUTH: &str = "urn:x-cast:com.google.cast.tp.deviceauth";

const NS_RECEIVER: &str = "urn:x-cast:com.google.cast.receiver";
const NS_CONNECTION: &str = "urn:x-cast:com.google.cast.tp.connection";
const NS_HEARTBEAT: &str = "urn:x-cast:com.google.cast.tp.heartbeat";
const NS_MEDIA: &str = "urn:x-cast:com.google.cast.media";
const NS_WEBRTC: &str = "urn:x-cast:com.google.cast.webrtc";

const APP_DEFAULT_MEDIA: &str = "CC1AD845";
const APP_MIRRORING: &str = "0F5096E8";
const APP_BACKDROP: &str = "E8C28D3C";

// ---------------------------------------------------------------- protobuf

#[derive(Default, Clone, Debug)]
struct CastMessage {
    protocol_version: u64,
    source_id: String,
    destination_id: String,
    namespace: String,
    payload_type: u64,
    payload_utf8: Option<String>,
    payload_binary: Option<Vec<u8>>,
}

fn put_varint(buf: &mut Vec<u8>, mut v: u64) {
    loop {
        let mut b = (v & 0x7f) as u8;
        v >>= 7;
        if v != 0 {
            b |= 0x80;
        }
        buf.push(b);
        if v == 0 {
            break;
        }
    }
}

fn read_varint(buf: &[u8], pos: &mut usize) -> Option<u64> {
    let mut result: u64 = 0;
    let mut shift = 0;
    while *pos < buf.len() {
        let b = buf[*pos];
        *pos += 1;
        result |= ((b & 0x7f) as u64) << shift;
        if b & 0x80 == 0 {
            return Some(result);
        }
        shift += 7;
        if shift > 63 {
            return None;
        }
    }
    None
}

fn enc_varint_field(buf: &mut Vec<u8>, field: u32, v: u64) {
    put_varint(buf, ((field as u64) << 3) | 0);
    put_varint(buf, v);
}

fn enc_bytes_field(buf: &mut Vec<u8>, field: u32, data: &[u8]) {
    put_varint(buf, ((field as u64) << 3) | 2);
    put_varint(buf, data.len() as u64);
    buf.extend_from_slice(data);
}

impl CastMessage {
    fn encode(&self) -> Vec<u8> {
        let mut body = Vec::new();
        enc_varint_field(&mut body, 1, self.protocol_version);
        if !self.source_id.is_empty() {
            enc_bytes_field(&mut body, 2, self.source_id.as_bytes());
        }
        if !self.destination_id.is_empty() {
            enc_bytes_field(&mut body, 3, self.destination_id.as_bytes());
        }
        enc_bytes_field(&mut body, 4, self.namespace.as_bytes());
        enc_varint_field(&mut body, 5, self.payload_type);
        if let Some(ref s) = self.payload_utf8 {
            enc_bytes_field(&mut body, 6, s.as_bytes());
        }
        if let Some(ref b) = self.payload_binary {
            enc_bytes_field(&mut body, 7, b);
        }
        let mut framed = Vec::with_capacity(body.len() + 4);
        framed.extend_from_slice(&(body.len() as u32).to_be_bytes());
        framed.extend_from_slice(&body);
        framed
    }

    fn decode(buf: &[u8]) -> Option<CastMessage> {
        let mut m = CastMessage::default();
        let mut pos = 0usize;
        while pos < buf.len() {
            let key = read_varint(buf, &mut pos)?;
            let field = (key >> 3) as u32;
            let wire = (key & 7) as u8;
            match wire {
                0 => {
                    let v = read_varint(buf, &mut pos)?;
                    if field == 1 {
                        m.protocol_version = v;
                    } else if field == 5 {
                        m.payload_type = v;
                    }
                }
                2 => {
                    let len = read_varint(buf, &mut pos)? as usize;
                    let end = pos.checked_add(len)?;
                    if end > buf.len() {
                        return None;
                    }
                    let data = &buf[pos..end];
                    pos = end;
                    match field {
                        2 => m.source_id = String::from_utf8_lossy(data).to_string(),
                        3 => m.destination_id = String::from_utf8_lossy(data).to_string(),
                        4 => m.namespace = String::from_utf8_lossy(data).to_string(),
                        6 => m.payload_utf8 = Some(String::from_utf8_lossy(data).to_string()),
                        7 => m.payload_binary = Some(data.to_vec()),
                        _ => {}
                    }
                }
                5 => {
                    pos = pos.checked_add(4)?;
                    if pos > buf.len() {
                        return None;
                    }
                }
                1 => {
                    pos = pos.checked_add(8)?;
                    if pos > buf.len() {
                        return None;
                    }
                }
                _ => return None,
            }
        }
        Some(m)
    }
}

// ---------------------------------------------------------------- logging

fn now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

static VERBOSE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// --auto-accept: skips the approval dialog. Only for scripted tests, and it says
/// so loudly at startup.
static AUTO_ACCEPT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn verbose() -> bool {
    VERBOSE.load(std::sync::atomic::Ordering::Relaxed)
}

/// Escape control characters so one log line stays one log line.
fn sanitize(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 || c == '\u{7f}' => {
                out.push_str(&format!("\\x{:02x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out
}

/// Key material must never reach a log: hide the value of every aes* field.
fn redact(s: &str) -> String {
    let mut out = s.to_string();
    for field in ["\"aesKey\"", "\"aesIvMask\"", "\"aesKeyMask\""] {
        let mut search = 0usize;
        while let Some(rel) = out[search..].find(field) {
            let after_field = search + rel + field.len();
            let bytes = out.as_bytes();
            let mut i = after_field;
            while i < bytes.len() && (bytes[i] == b' ' || bytes[i] == b':') {
                i += 1;
            }
            if i < bytes.len() && bytes[i] == b'"' {
                let vstart = i + 1;
                let mut vend = vstart;
                while vend < bytes.len() && bytes[vend] != b'"' {
                    vend += 1;
                }
                out.replace_range(vstart..vend, "***");
                search = vstart + 3;
            } else {
                search = after_field;
            }
        }
    }
    out
}

fn log_line(s: &str) {
    println!("[{}] {}", now_ms(), s);
    let _ = std::io::stdout().flush();
}

// ---------------------------------------------------------------- state

#[derive(Clone)]
struct AppEntry {
    app_id: String,
    display_name: String,
    transport_id: String,
    session_id: String,
}

#[derive(Clone)]
struct MediaEntry {
    media_session_id: i64,
    content_id: String,
    content_type: String,
    player_state: String,
    duration: f64,
    current_time: f64,
}

struct State {
    device_id: String,
    name: String,
    receiver_id: String,
    apps: Vec<AppEntry>,
    media: Vec<MediaEntry>,
    next_transport: i64,
    next_session: i64,
    next_media_session: i64,
    decode: bool,
    device_cert_der: Vec<u8>,
    device_key_pkcs8: Vec<u8>,
    frame_slot: caststream::FrameSlot,
    shared: Arc<gui::Shared>,
    stream_stop: Option<Arc<std::sync::atomic::AtomicBool>>,
}

type TlsStream = StreamOwned<ServerConnection, TcpStream>;

fn send_msg(w: &mut TlsStream, source: &str, dest: &str, ns: &str, payload: &str) {
    let m = CastMessage {
        protocol_version: 0,
        source_id: source.to_string(),
        destination_id: dest.to_string(),
        namespace: ns.to_string(),
        payload_type: 0,
        payload_utf8: Some(payload.to_string()),
        payload_binary: None,
    };
    let bytes = m.encode();
    if let Err(e) = w.write_all(&bytes) {
        log_line(&format!("!! write error: {e}"));
    }
    let _ = w.flush();
    if verbose() {
        log_line(&format!(">> [{} -> {}] ns={} {}", source, dest, ns, redact(&sanitize(&payload))));
    }
}

fn app_json(a: &AppEntry) -> Value {
    let namespaces: Vec<Value> = vec![
        json!({"name": NS_MEDIA}),
        json!({"name": NS_CONNECTION}),
        json!({"name": NS_WEBRTC}),
        json!({"name": "urn:x-cast:com.google.cast.streaming"}),
    ];
    json!({
        "appId": a.app_id,
        "displayName": a.display_name,
        "isIdleScreen": false,
        "launchedFromCloud": false,
        "namespaces": namespaces,
        "sessionId": a.session_id,
        "statusText": "Ready To Cast",
        "transportId": a.transport_id
    })
}

fn receiver_status(st: &State, request_id: Option<Value>) -> String {
    let apps: Vec<Value> = st.apps.iter().map(app_json).collect();
    let mut v = json!({
        "type": "RECEIVER_STATUS",
        "status": {
            "applications": apps,
            "isActiveInput": true,
            "isStandBy": false,
            "volume": {
                "controlType": "attenuation",
                "level": 1.0,
                "muted": false,
                "stepInterval": 0.05
            },
            "userEq": {}
        }
    });
    if let Some(rid) = request_id {
        v["requestId"] = rid;
    }
    v.to_string()
}

fn media_status(request_id: Option<Value>, status: Vec<Value>) -> String {
    let mut v = json!({"type": "MEDIA_STATUS", "status": status});
    if let Some(rid) = request_id {
        v["requestId"] = rid;
    }
    v.to_string()
}

fn media_entry_json(m: &MediaEntry) -> Value {
    json!({
        "mediaSessionId": m.media_session_id,
        "playbackRate": 1,
        "playerState": m.player_state,
        "currentTime": m.current_time,
        "supportedMediaCommands": 15,
        "volume": {"level": 1.0, "muted": false},
        "media": {
            "contentId": m.content_id,
            "contentType": m.content_type,
            "streamType": "BUFFERED",
            "duration": m.duration
        }
    })
}

fn app_display_name(app_id: &str) -> String {
    match app_id {
        APP_DEFAULT_MEDIA => "Default Media Receiver".to_string(),
        APP_MIRRORING => "Mirroring".to_string(),
        APP_BACKDROP => "Backdrop".to_string(),
        other => other.to_string(),
    }
}

// ---------------------------------------------------------------- media decode



// ---------------------------------------------------------------- identity

/// ~/.local/share/bob-cast (or $XDG_DATA_HOME/bob-cast), created 0700.
fn identity_dir() -> Option<std::path::PathBuf> {
    // no home directory: keep the identity in memory instead of writing somewhere
    // unexpected
    let base = std::env::var_os("XDG_DATA_HOME")
        .map(std::path::PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".local/share"))
        })?;
    let dir = base.join("bob-cast");
    std::fs::create_dir_all(&dir).ok()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
    }
    Some(dir)
}

fn identity_paths() -> Option<(String, String)> {
    let dir = identity_dir()?;
    Some((
        dir.join("receiver-key.der").to_string_lossy().to_string(),
        dir.join("receiver-cert.der").to_string_lossy().to_string(),
    ))
}

/// Write a file only if nothing is there yet, with 0600 from the first byte.
fn write_private(path: &str, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts.open(path)?;
    f.write_all(data)?;
    f.sync_all().ok();
    Ok(())
}

/// Device certificate + key. Generated in-process (RSA 2048, self-signed) and reused
/// across runs so a phone that trusted the device keeps trusting it.
/// Device certificate + key as DER, so nothing has to parse PEM back.
/// Generated in-process (RSA 2048, self-signed) and reused across runs so a phone
/// that trusted this device keeps trusting it. `None` paths mean memory only.
fn load_or_create_identity(
    key_path: Option<&str>,
    cert_path: Option<&str>,
    device_id: &str,
) -> (Vec<u8>, Vec<u8>) {
    use rsa::pkcs8::EncodePrivateKey;

    if let (Some(kp), Some(cp)) = (key_path, cert_path) {
        if let (Ok(key_der), Ok(cert_der)) = (std::fs::read(kp), std::fs::read(cp)) {
            // a corrupt file is ignored and replaced, never trusted blindly
            if key_der.len() > 64 && cert_der.len() > 64 {
                return (cert_der, key_der);
            }
        }
    }

    let mut rng = rand::thread_rng();
    let private_key = rsa::RsaPrivateKey::new(&mut rng, 2048).expect("rsa keygen");
    let key_der = private_key
        .to_pkcs8_der()
        .expect("pkcs8 der")
        .as_bytes()
        .to_vec();

    let key_pair = rcgen::KeyPair::from_pkcs8_der_and_sign_algo(
        &rustls::pki_types::PrivatePkcs8KeyDer::from(key_der.clone()),
        &rcgen::PKCS_RSA_SHA256,
    )
    .expect("rcgen key pair");
    let params = rcgen::CertificateParams::new(vec![device_id.to_string()]).expect("params");
    let cert = params.self_signed(&key_pair).expect("self signed");
    let cert_der = cert.der().to_vec();

    // create_new: an existing file is never followed or overwritten
    if let (Some(kp), Some(cp)) = (key_path, cert_path) {
        let _ = write_private(kp, &key_der);
        let _ = write_private(cp, &cert_der);
        let _ = set_private_perms(kp);
        let _ = set_private_perms(cp);
    }

    (cert_der, key_der)
}

fn set_private_perms(path: &str) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    let _ = path;
}

// ---------------------------------------------------------------- device auth

fn decode_auth_challenge(buf: &[u8]) -> Option<Vec<u8>> {
    // AuthChallenge { bytes challenge = 1; }
    let mut pos = 0usize;
    while pos < buf.len() {
        let key = read_varint(buf, &mut pos)?;
        let field = (key >> 3) as u32;
        let wire = (key & 7) as u8;
        if wire == 2 {
            let len = read_varint(buf, &mut pos)? as usize;
            let end = pos.checked_add(len)?;
            if end > buf.len() {
                return None;
            }
            let data = buf[pos..end].to_vec();
            pos = end;
            if field == 1 {
                return Some(data);
            }
        } else if wire == 0 {
            read_varint(buf, &mut pos)?;
        } else {
            return None;
        }
    }
    None
}

fn encode_auth_response(signature: &[u8], cert: &[u8]) -> Vec<u8> {
    // AuthResponse { bytes signature = 1; bytes client_auth_certificate = 2; }
    let mut out = Vec::new();
    enc_bytes_field(&mut out, 1, signature);
    enc_bytes_field(&mut out, 2, cert);
    out
}

fn sign_sha256(pkcs8: &[u8], data: &[u8]) -> Result<Vec<u8>, String> {
    let kp = ring::signature::RsaKeyPair::from_pkcs8(pkcs8).map_err(|e| format!("{e:?}"))?;
    let mut sig = vec![0u8; kp.public().modulus_len()];
    kp.sign(
        &ring::signature::RSA_PKCS1_SHA256,
        &ring::rand::SystemRandom::new(),
        data,
        &mut sig,
    )
    .map_err(|e| format!("{e:?}"))?;
    Ok(sig)
}

// ---------------------------------------------------------------- session

/// Live connection slots. Released by Drop, never by a trailing statement.
static LIVE_CONNS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
const MAX_CONNECTIONS: usize = 4;

struct ConnSlot;
impl ConnSlot {
    fn acquire() -> Option<ConnSlot> {
        use std::sync::atomic::Ordering::SeqCst;
        if LIVE_CONNS.fetch_add(1, SeqCst) >= MAX_CONNECTIONS {
            LIVE_CONNS.fetch_sub(1, SeqCst);
            return None;
        }
        Some(ConnSlot)
    }
}
impl Drop for ConnSlot {
    fn drop(&mut self) {
        LIVE_CONNS.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

/// Only one device may sit behind the approval dialog; the rest are told to go
/// away instead of queueing up and eating connection slots.
static PENDING_ASKS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
const MAX_PENDING_ASKS: usize = 1;

struct AskSlot;
impl AskSlot {
    fn acquire() -> Option<AskSlot> {
        use std::sync::atomic::Ordering::SeqCst;
        if PENDING_ASKS.fetch_add(1, SeqCst) >= MAX_PENDING_ASKS {
            PENDING_ASKS.fetch_sub(1, SeqCst);
            return None;
        }
        Some(AskSlot)
    }
}
impl Drop for AskSlot {
    fn drop(&mut self) {
        PENDING_ASKS.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

/// Per-address cool-down after a rejection, doubling up to a minute.
static REJECTS: Mutex<Option<std::collections::HashMap<IpAddr, (u32, std::time::Instant)>>> =
    Mutex::new(None);

fn cooldown_remaining(ip: IpAddr) -> Option<std::time::Duration> {
    let g = REJECTS.lock().unwrap_or_else(|e| e.into_inner());
    let map = g.as_ref()?;
    let (_, until) = map.get(&ip)?;
    let now = std::time::Instant::now();
    if *until > now {
        Some(until.duration_since(now))
    } else {
        None
    }
}

fn note_rejection(ip: IpAddr) {
    let mut g = REJECTS.lock().unwrap_or_else(|e| e.into_inner());
    let map = g.get_or_insert_with(std::collections::HashMap::new);
    let entry = map.entry(ip).or_insert((0, std::time::Instant::now()));
    entry.0 = entry.0.saturating_add(1);
    let secs = 5u64.saturating_mul(1u64 << (entry.0.min(4) - 1)).min(60);
    entry.1 = std::time::Instant::now() + std::time::Duration::from_secs(secs);
}

fn clear_rejections(ip: IpAddr) {
    let mut g = REJECTS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(map) = g.as_mut() {
        map.remove(&ip);
    }
}

fn handle_connection(tls: TcpStream, cfg: Arc<ServerConfig>, st: Arc<Mutex<State>>) {
    let Some(_slot) = ConnSlot::acquire() else {
        log_line("!! too many connections, dropping this one");
        let _ = tls.shutdown(std::net::Shutdown::Both);
        return;
    };
    let Some(peer_addr) = tls.peer_addr().ok() else {
        log_line("!! connection without a peer address, dropping it");
        return;
    };
    let peer = peer_addr.to_string();
    let peer_ip = Some(peer_addr.ip());
    if let Some(left) = cooldown_remaining(peer_addr.ip()) {
        log_line(&format!(
            "== {peer} is cooling down for {}s after a rejection, dropping",
            left.as_secs()
        ));
        let _ = tls.shutdown(std::net::Shutdown::Both);
        return;
    }
    // a silent peer must not hold a slot forever
    let _ = tls.set_read_timeout(Some(std::time::Duration::from_secs(30)));
    let _ = tls.set_write_timeout(Some(std::time::Duration::from_secs(10)));
    log_line(&format!("== TCP connect from {peer}"));
    println!(">> device connected from {peer}");
    {
        let s = st.lock().unwrap_or_else(|e| e.into_inner());
        s.shared.set(gui::UiState::Connecting, "جهاز بيتصل دلوقتي");
    }
    let conn = match ServerConnection::new(cfg) {
        Ok(c) => c,
        Err(e) => {
            log_line(&format!("!! rustls conn error: {e}"));
            return;
        }
    };
    let mut w = StreamOwned::new(conn, tls);
    log_line(&format!("== TLS session opened with {peer}"));

    // nothing is served until the user accepts this device
    let auto = AUTO_ACCEPT.load(std::sync::atomic::Ordering::Relaxed);
    if !auto {
        let Some(_ask_slot) = AskSlot::acquire() else {
            log_line(&format!("== another device is already waiting for approval, dropping {peer}"));
            let _ = w.sock.shutdown(std::net::Shutdown::Both);
            return;
        };
        let label = format!("جهاز على الشبكة من {peer}");
        let shared = { st.lock().unwrap_or_else(|e| e.into_inner()).shared.clone() };
        let accepted = shared.ask(label);
        if accepted {
            clear_rejections(peer_addr.ip());
        } else {
            note_rejection(peer_addr.ip());
        }
        if !accepted {
            log_line(&format!("== device {peer} rejected by the user"));
            let _ = w.sock.shutdown(std::net::Shutdown::Both);
            shared.set(gui::UiState::Waiting, "");
            return;
        }
        log_line(&format!("== device {peer} accepted by the user"));
        shared.set(gui::UiState::Connecting, "جهاز بيتصل دلوقتي");
    }
    loop {
        let mut lenbuf = [0u8; 4];
        if let Err(e) = w.read_exact(&mut lenbuf) {
            log_line(&format!("== connection closed ({e})"));
            return;
        }
        let n = u32::from_be_bytes(lenbuf) as usize;
        if n == 0 || n > (1 << 22) {
            log_line(&format!("!! bad frame length {n}"));
            return;
        }
        let mut body = vec![0u8; n];
        if let Err(e) = w.read_exact(&mut body) {
            log_line(&format!("== read error ({e})"));
            return;
        }
        let msg = match CastMessage::decode(&body) {
            Some(m) => m,
            None => {
                log_line("!! could not decode CastMessage");
                continue;
            }
        };
        let payload = msg.payload_utf8.clone().unwrap_or_default();
        if verbose() {
            log_line(&format!(
                "<< [{} -> {}] ns={} {}",
                msg.source_id,
                msg.destination_id,
                msg.namespace,
                redact(&sanitize(&payload))
            ));
        }
        let from = msg.source_id.clone();
        let me = msg.destination_id.clone();
        // reply as the id the sender addressed us by (receiver-0, receiver-<uuid>, or a transport)
        let _recv_id = me.clone();
        let v: Value = serde_json::from_str(&payload).unwrap_or(Value::Null);

        match msg.namespace.as_str() {
            NS_DEVICEAUTH => {
                // CASTV2 device authentication: sender sends AuthChallenge, device signs it.
                let payload_bytes = msg.payload_binary.clone().unwrap_or_default();
                let challenge = decode_auth_challenge(&payload_bytes).unwrap_or_default();
                log_line(&format!(
                    "== DEVICEAUTH challenge received ({} bytes)",
                    challenge.len()
                ));
                println!(">> بيتم التصادق على الشهادة (device auth)...");
                let (cert, key) = {
                    let s = st.lock().unwrap_or_else(|e| e.into_inner());
                    (s.device_cert_der.clone(), s.device_key_pkcs8.clone())
                };
                let mut to_sign = challenge.clone();
                to_sign.extend_from_slice(&cert);
                match sign_sha256(&key, &to_sign) {
                    Ok(sig) => {
                        let reply = encode_auth_response(&sig, &cert);
                        let m = CastMessage {
                            protocol_version: 0,
                            source_id: me.clone(),
                            destination_id: from.clone(),
                            namespace: NS_DEVICEAUTH.to_string(),
                            payload_type: 1,
                            payload_utf8: None,
                            payload_binary: Some(reply),
                        };
                        let bytes = m.encode();
                        let _ = w.write_all(&bytes);
                        let _ = w.flush();
                        log_line(&format!(
                            "== DEVICEAUTH signed reply sent ({} byte signature)",
                            sig.len()
                        ));
                    }
                    Err(e) => log_line(&format!("!! deviceauth signing failed: {e}")),
                }
            }
            NS_CONNECTION => {
                let t = v["type"].as_str().unwrap_or("");
                if t == "CONNECT" {
                    let reply = json!({"type": "CONNECT"}).to_string();
                    send_msg(&mut w, &me, &from, NS_CONNECTION, &reply);
                } else {
                    log_line(&format!("== connection namespace: {t}"));
                }
            }
            NS_HEARTBEAT => {
                let t = v["type"].as_str().unwrap_or("");
                if t == "PING" {
                    let rid = v.get("requestId").cloned().unwrap_or(Value::Null);
                    let mut p = json!({"type": "PONG"});
                    if !rid.is_null() {
                        p["requestId"] = rid;
                    }
                    send_msg(&mut w, &me, &from, NS_HEARTBEAT, &p.to_string());
                }
            }
            NS_RECEIVER => {
                let t = v["type"].as_str().unwrap_or("").to_string();
                let rid = v.get("requestId").cloned();
                match t.as_str() {
                    "GET_STATUS" => {
                        let body = {
                            let s = st.lock().unwrap_or_else(|e| e.into_inner());
                            receiver_status(&s, rid)
                        };
                        send_msg(&mut w, &me, &from, NS_RECEIVER, &body);
                    }
                    "LAUNCH" => {
                        let app_id = v["appId"].as_str().unwrap_or("").to_string();
                        let (body, transport) = {
                            let mut s = st.lock().unwrap_or_else(|e| e.into_inner());
                            // a real device replaces whatever is running when a new LAUNCH arrives
                            s.apps.clear();
                            s.media.clear();
                            if s.apps.is_empty() {
                                s.next_transport += 1;
                                s.next_session += 1;
                                let transport =
                                    format!("{}-{}", s.device_id.replace('-', ""), s.next_transport);
                                let session =
                                    format!("{}-{}", s.device_id.replace('-', ""), s.next_session);
                                s.apps.push(AppEntry {
                                    app_id: app_id.clone(),
                                    display_name: app_display_name(&app_id),
                                    transport_id: transport.clone(),
                                    session_id: session,
                                });
                                log_line(&format!("== LAUNCH app {app_id} -> transport {transport}"));
                                (receiver_status(&s, rid), Some(transport))
                            } else {
                                (receiver_status(&s, rid), None)
                            }
                        };
                        send_msg(&mut w, &me, &from, NS_RECEIVER, &body);
                        if let Some(transport) = transport {
                            let connect = json!({"type": "CONNECT"}).to_string();
                            send_msg(&mut w, &transport, &from, NS_CONNECTION, &connect);
                            let body = {
                                let s = st.lock().unwrap_or_else(|e| e.into_inner());
                                media_status(None, vec![])
                            };
                            send_msg(&mut w, &transport, &from, NS_MEDIA, &body);
                        }
                    }
                    "STOP" => {
                        let body = {
                            let mut s = st.lock().unwrap_or_else(|e| e.into_inner());
                            s.apps.clear();
                            s.media.clear();
                            log_line("== STOP app");
                            receiver_status(&s, rid)
                        };
                        send_msg(&mut w, &me, &from, NS_RECEIVER, &body);
                    }
                    "SET_VOLUME" => {
                        let body = {
                            let s = st.lock().unwrap_or_else(|e| e.into_inner());
                            receiver_status(&s, rid)
                        };
                        send_msg(&mut w, &me, &from, NS_RECEIVER, &body);
                    }
                    "GET_APP_AVAILABILITY" => {
                        let mut avail = serde_json::Map::new();
                        if let Some(arr) = v["appId"].as_array() {
                            for a in arr {
                                if let Some(id) = a.as_str() {
                                    // this receiver is the mirroring app and nothing else
                                    let state = if id.eq_ignore_ascii_case(APP_MIRRORING) {
                                        json!("APP_AVAILABLE")
                                    } else {
                                        json!("APP_UNAVAILABLE")
                                    };
                                    avail.insert(id.to_string(), state);
                                }
                            }
                        }
                        let mut p = json!({"type": "GET_APP_AVAILABILITY", "availability": avail});
                        if let Some(r) = rid {
                            p["requestId"] = r;
                        }
                        send_msg(&mut w, &me, &from, NS_RECEIVER, &p.to_string());
                    }
                    other => log_line(&format!("== unhandled receiver message: {other}")),
                }
            }
            NS_MEDIA => {
                let t = v["type"].as_str().unwrap_or("").to_string();
                let rid = v.get("requestId").cloned();
                match t.as_str() {
                    "GET_STATUS" => {
                        let body = {
                            let s = st.lock().unwrap_or_else(|e| e.into_inner());
                            let entries: Vec<Value> = s.media.iter().map(media_entry_json).collect();
                            media_status(rid, entries)
                        };
                        send_msg(&mut w, &me, &from, NS_MEDIA, &body);
                    }
                    "LOAD" => {
                        let content_id = v["media"]["contentId"].as_str().unwrap_or("").to_string();
                        let content_type = v["media"]["contentType"]
                            .as_str()
                            .unwrap_or("video/mp4")
                            .to_string();
                        let duration = v["media"]["duration"].as_f64().unwrap_or(0.0);
                        let (body, decode) = {
                            let mut s = st.lock().unwrap_or_else(|e| e.into_inner());
                            s.next_media_session += 1;
                            let msid = s.next_media_session;
                            s.media = vec![MediaEntry {
                                media_session_id: msid,
                                content_id: content_id.clone(),
                                content_type: content_type.clone(),
                                player_state: "PLAYING".to_string(),
                                duration,
                                current_time: 0.0,
                            }];
                            log_line(&format!("== LOAD media {content_id} ({content_type})"));
                            let entries: Vec<Value> =
                                s.media.iter().map(media_entry_json).collect();
                            (media_status(rid, entries), s.decode)
                        };
                        send_msg(&mut w, &me, &from, NS_MEDIA, &body);
                        let _ = decode;
                    }
                    "PLAY" | "PAUSE" | "STOP" | "SEEK" => {
                        let body = {
                            let mut s = st.lock().unwrap_or_else(|e| e.into_inner());
                            if let Some(m) = s.media.first_mut() {
                                match t.as_str() {
                                    "PAUSE" => m.player_state = "PAUSED".to_string(),
                                    "PLAY" => m.player_state = "PLAYING".to_string(),
                                    "STOP" => m.player_state = "IDLE".to_string(),
                                    "SEEK" => {
                                        m.current_time = v["currentTime"].as_f64().unwrap_or(0.0)
                                    }
                                    _ => {}
                                }
                            }
                            let entries: Vec<Value> = s.media.iter().map(media_entry_json).collect();
                            media_status(rid, entries)
                        };
                        send_msg(&mut w, &me, &from, NS_MEDIA, &body);
                    }
                    other => log_line(&format!("== unhandled media message: {other}")),
                }
            }
            NS_WEBRTC => {
                let t = v["type"].as_str().unwrap_or("").to_string();
                log_line(&format!("== WEBRTC message type={t}"));
                if t == "OFFER" {
                    let plan = caststream::parse_offer(&v["offer"]);
                    log_line(&format!(
                        "== OFFER: video={:?} audio={:?} sendIndexes={:?}",
                        plan.video
                            .as_ref()
                            .map(|s| format!("{}/{}pt ssrc={}", s.codec, s.payload_type, s.ssrc)),
                        plan.audio
                            .as_ref()
                            .map(|s| format!("{}/{}pt ssrc={} {}Hz", s.codec, s.payload_type, s.ssrc, s.sample_rate)),
                        plan.indexes
                    ));
                    if let Some(stream) = plan.video.clone() {
                        let (slot, status, stop) = {
                            let mut s = st.lock().unwrap_or_else(|e| e.into_inner());
                            // a new offer replaces the running session
                            if let Some(prev) = s.stream_stop.take() {
                                prev.store(true, std::sync::atomic::Ordering::Relaxed);
                            }
                            let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
                            s.stream_stop = Some(stop.clone());
                            (s.frame_slot.clone(), s.shared.clone(), stop)
                        };
                        status.set(gui::UiState::Connecting, "وصل طلب البث، بفتح منفذ الميديا");
                        match caststream::start_session(
                            stream,
                            plan.audio.clone(),
                            slot,
                            status,
                            stop,
                            peer_ip,
                        ) {
                            Some(port) => {
                                let answer = caststream::build_answer(
                                    &v["seqNum"],
                                    &plan.indexes,
                                    &plan.ssrcs,
                                    port,
                                );
                                log_line(&format!(
                                    "== ANSWER sent: udpPort={} sendIndexes={:?}",
                                    port, plan.indexes
                                ));
                                send_msg(&mut w, &me, &from, NS_WEBRTC, &answer.to_string());
                            }
                            None => {
                                let err = json!({
                                    "type": "ANSWER",
                                    "seqNum": v["seqNum"].clone(),
                                    "result": "error",
                                    "error": {"code": "internal", "description": "no udp socket"}
                                });
                                send_msg(&mut w, &me, &from, NS_WEBRTC, &err.to_string());
                            }
                        }
                    } else {
                        let err = json!({
                            "type": "ANSWER",
                            "seqNum": v["seqNum"].clone(),
                            "result": "error",
                            "error": {"code": "unsupported", "description": "no supported h264 stream offered"}
                        });
                        send_msg(&mut w, &me, &from, NS_WEBRTC, &err.to_string());
                    }
                }
            }
            other => {
                log_line(&format!("== unhandled namespace: {other}"));
            }
        }
    }
}

// ---------------------------------------------------------------- main

fn local_ip() -> Option<IpAddr> {
    // offline-first: ask the kernel which address it would use to reach the
    // default gateway. Falls back to a public address, then to loopback.
    let mut targets: Vec<String> = Vec::new();
    if let Ok(routes) = std::fs::read_to_string("/proc/net/route") {
        for line in routes.lines().skip(1) {
            let f: Vec<&str> = line.split_whitespace().collect();
            if f.len() < 3 || f[1] != "00000000" {
                continue;
            }
            if let Ok(gw) = u32::from_str_radix(f[2], 16) {
                let b = gw.to_le_bytes();
                targets.push(format!("{}.{}.{}.{}:80", b[0], b[1], b[2], b[3]));
            }
        }
    }
    targets.push("8.8.8.8:80".to_string());
    for t in targets {
        if let Ok(s) = std::net::UdpSocket::bind("0.0.0.0:0") {
            if s.connect(&t).is_ok() {
                if let Ok(a) = s.local_addr() {
                    let ip = a.ip();
                    if !ip.is_loopback() && !ip.is_unspecified() {
                        return Some(ip);
                    }
                }
            }
        }
    }
    None
}

fn run_gui(
    shared: Arc<gui::Shared>,
    _tls: Arc<ServerConfig>,
    _state: Arc<Mutex<State>>,
    _port: u16,
    name: String,
) {
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_inner_size([1100.0, 700.0])
            .with_min_inner_size([900.0, 600.0])
            .with_title(format!("{name} - screen receiver"))
            .with_icon(eframe::egui::IconData {
                rgba: include_bytes!("../assets/icons/bob-cast-128.rgba").to_vec(),
                width: 128,
                height: 128,
            }),
        ..Default::default()
    };
    let sh = shared.clone();
    let res = eframe::run_native(
        "Bob Cast",
        options,
        Box::new(move |_cc| Ok(Box::new(gui::App::new(sh)))),
    );
    if let Err(e) = res {
        log_line(&format!("!! GUI failed to start: {e}"));
        // headless fallback: keep the receiver running without a window
        loop {
            std::thread::sleep(std::time::Duration::from_secs(3600));
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mut name = "Bob Cast".to_string();
    let mut port: u16 = 8009;
    let mut decode = false;
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--name" => {
                if i + 1 < args.len() {
                    name = args[i + 1].clone();
                    i += 1;
                }
            }
            "--port" => {
                if i + 1 < args.len() {
                    port = args[i + 1].parse().unwrap_or(8009);
                    i += 1;
                }
            }
            "--decode" => decode = true,
            "--auto-accept" => {
                AUTO_ACCEPT.store(true, std::sync::atomic::Ordering::Relaxed);
            }
            "--verbose" | "-v" => {
                VERBOSE.store(true, std::sync::atomic::Ordering::Relaxed);
            }
            _ => {}
        }
        i += 1;
    }

    let ts = now_ms();
    let device_id = format!(
        "{:08x}-{:04x}-4{:03x}-a{:03x}-{:012x}",
        (ts & 0xffff_ffff) as u32,
        ((ts >> 32) & 0xffff) as u16,
        ((ts >> 8) & 0x0fff) as u16,
        (ts & 0x0fff) as u16,
        (ts as u64).wrapping_mul(2654435761) & 0xffff_ffff_ffff
    );
    let receiver_id = format!("receiver-{device_id}");
    log_line(&format!(
        "== starting cast receiver: name='{name}' port={port} device_id={device_id}"
    ));

    // Real cast devices present an RSA certificate, and the sender's device-auth step
    // makes the device sign a challenge with that key. Generate it in-process so the
    // binary has no runtime dependency on the openssl CLI (needed for Windows/macOS).
    let paths = identity_paths();
    let (cert_der_bytes, key_pkcs8) = match &paths {
        Some((k, c)) => load_or_create_identity(Some(k), Some(c), &device_id),
        None => load_or_create_identity(None, None, &device_id),
    };
    let certs = vec![CertificateDer::from(cert_der_bytes.clone())];
    let key = rustls::pki_types::PrivateKeyDer::Pkcs8(
        rustls::pki_types::PrivatePkcs8KeyDer::from(key_pkcs8.clone()),
    );
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let tls_cfg = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("tls versions")
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .expect("tls config");
    let tls_cfg = Arc::new(tls_cfg);

    let ip = local_ip().unwrap_or(IpAddr::from([127, 0, 0, 1]));
    let daemon = ServiceDaemon::new().expect("mdns daemon");
    let instance = format!("BobCast-{}", &device_id[..6]);
    let host = format!("bobcast-{}.local.", &device_id[..6]);
    let mut props: HashMap<String, String> = HashMap::new();
    props.insert("id".into(), device_id.clone());
    props.insert("md".into(), "Chromecast".into());
    props.insert("fn".into(), name.clone());
    props.insert("ca".into(), "5".into());
    props.insert("st".into(), "0".into());
    props.insert("bs".into(), "FA8FCA5E0001".into());
    props.insert("nf".into(), "1".into());
    props.insert("rs".into(), "".into());
    props.insert("ve".into(), "05".into());
    props.insert("ic".into(), "/setup/icon.png".into());
    let service = ServiceInfo::new(
        "_googlecast._tcp.local.",
        &instance,
        &host,
        ip.to_string(),
        port,
        props,
    )
    .expect("service info");
    match daemon.register(service) {
        Ok(_) => log_line(&format!(
            "== mDNS registered _googlecast._tcp.local. as '{instance}' on {ip}:{port}"
        )),
        Err(e) => log_line(&format!("!! mDNS register failed: {e}")),
    }

    let frame_slot: caststream::FrameSlot = Arc::new(Mutex::new(None));
    let shared = gui::Shared::new(name.clone(), frame_slot.clone());
    let state = Arc::new(Mutex::new(State {
        device_id: device_id.clone(),
        name: name.clone(),
        receiver_id: receiver_id.clone(),
        apps: Vec::new(),
        media: Vec::new(),
        next_transport: 0,
        next_session: 0,
        next_media_session: 0,
        decode,
        device_cert_der: cert_der_bytes,
        device_key_pkcs8: key_pkcs8,
        frame_slot: frame_slot.clone(),
        shared: shared.clone(),
        stream_stop: None,
    }));

    let listener = match TcpListener::bind(("0.0.0.0", port)) {
        Ok(l) => l,
        Err(e) => {
            shared.set(gui::UiState::Error, format!("المنفذ {port} مشغول: {e}"));
            log_line(&format!("!! cannot bind port {port}: {e}"));
            run_gui(shared.clone(), tls_cfg.clone(), state.clone(), port, name.clone());
            return;
        }
    };
    log_line(&format!("== listening for CASTV2 on 0.0.0.0:{port}"));
    println!();
    println!("======================================================");
    if AUTO_ACCEPT.load(std::sync::atomic::Ordering::Relaxed) {
        println!("  !! تحذير: --auto-accept شغال — أي جهاز على الشبكة هيتقبل من غير موافقة");
    }
    println!("  Bob Cast - شغال");
    println!("  الاسم اللي هيظهر على الموبايل: {name}");
    println!("  الخطوات: افتح بث الشاشة / Cast على الموبايل واختار الاسم ده");
    println!("  سيب الشاشة دي مفتوحة. للإيقاف: Ctrl+C");
    println!("======================================================");
    println!();
    {
        let cfg = tls_cfg.clone();
        let st = state.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                match stream {
                    Ok(s) => {
                        // the slot is taken inside the worker and released by Drop,
                        // so a panic can never leak a slot for good
                        let cfg = cfg.clone();
                        let st = st.clone();
                        std::thread::spawn(move || handle_connection(s, cfg, st));
                    }
                    Err(e) => log_line(&format!("!! accept error: {e}")),
                }
            }
        });
    }
    // keep the mDNS daemon alive for the life of the process
    std::mem::forget(daemon);
    run_gui(shared.clone(), tls_cfg.clone(), state.clone(), port, name.clone());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn varint_reads_and_stops() {
        let mut pos = 0;
        assert_eq!(read_varint(&[0x08], &mut pos), Some(8));
        let mut pos = 0;
        assert_eq!(read_varint(&[0xac, 0x02], &mut pos), Some(300));
        let mut pos = 0;
        assert_eq!(read_varint(&[], &mut pos), None);
        // more than ten continuation bytes must not loop forever
        let mut pos = 0;
        assert_eq!(read_varint(&[0xff; 12], &mut pos), None);
    }

    #[test]
    fn cast_message_roundtrip() {
        let m = CastMessage {
            protocol_version: 0,
            source_id: "sender-0".into(),
            destination_id: "receiver-0".into(),
            namespace: NS_CONNECTION.into(),
            payload_type: 0,
            payload_utf8: Some("{\"type\":\"PING\"}".into()),
            payload_binary: None,
        };
        let bytes = m.encode();
        let back = CastMessage::decode(&bytes).expect("decodes");
        assert_eq!(back.source_id, "sender-0");
        assert_eq!(back.namespace, NS_CONNECTION);
        assert_eq!(back.payload_utf8.as_deref(), Some("{\"type\":\"PING\"}"));
    }

    #[test]
    fn cast_message_rejects_a_length_past_the_end() {
        // field 2 (source_id), wire type 2, length 200 but only two bytes follow
        let bytes = [0x12, 0xc8, 0x01, 0x41, 0x42];
        assert!(CastMessage::decode(&bytes).is_none());
    }

    #[test]
    fn redaction_hides_key_material() {
        let line = r#"{"aesKey":"00112233445566778899aabbccddeeff","aesIvMask":"ffeeddccbbaa99887766554433221100"}"#;
        let out = redact(line);
        assert!(!out.contains("00112233445566778899aabbccddeeff"));
        assert!(!out.contains("ffeeddccbbaa99887766554433221100"));
        assert!(out.contains("\"aesKey\":\"***\""));
    }

    #[test]
    fn sanitize_escapes_control_characters() {
        let out = sanitize("a\nb\tc\u{7}");
        assert_eq!(out, "a\\nb\\tc\\x07");
        assert!(!out.contains('\n'));
    }
}
