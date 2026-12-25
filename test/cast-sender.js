#!/usr/bin/env node
// A dependency-free cast-streaming sender, used to test the Bob Cast Android receiver
// without a phone. It speaks the same wire protocol the desktop receiver implements:
// TLS 8009 -> device auth -> CASTV2 LAUNCH of the mirroring app -> OFFER -> ANSWER ->
// RTP/UDP frames encrypted with AES-128-CTR.
//
// usage: node cast-sender.js <host> <port> [--h264 file.h264] [--seconds N] [--size 720x1280]

const tls = require('tls');
const dgram = require('dgram');
const crypto = require('crypto');
const fs = require('fs');

const MIRRORING_APP = '0F5096E8';

// ---------- protobuf (only the CastMessage fields we need) ----------
function varint(n) {
  const out = [];
  let v = BigInt(n);
  while (true) {
    let b = Number(v & 0x7fn);
    v >>= 7n;
    if (v !== 0n) out.push(b | 0x80);
    else { out.push(b); break; }
  }
  return Buffer.from(out);
}
function tag(field, wire) { return varint((field << 3) | wire); }
function pbBytes(field, buf) { return Buffer.concat([tag(field, 2), varint(buf.length), buf]); }
function pbString(field, s) { return pbBytes(field, Buffer.from(s, 'utf8')); }
function pbUint(field, n) { return Buffer.concat([tag(field, 0), varint(n)]); }

function encodeCastMessage({ source, dest, namespace, payloadUtf8, payloadBinary }) {
  const parts = [pbUint(1, 0)];
  if (source) parts.push(pbString(2, source));
  if (dest) parts.push(pbString(3, dest));
  parts.push(pbString(4, namespace));
  parts.push(pbUint(5, payloadBinary ? 1 : 0));
  if (payloadUtf8) parts.push(pbString(6, payloadUtf8));
  if (payloadBinary) parts.push(pbBytes(7, payloadBinary));
  const body = Buffer.concat(parts);
  const head = Buffer.alloc(4);
  head.writeUInt32BE(body.length, 0);
  return Buffer.concat([head, body]);
}

function decodeCastMessage(buf) {
  let pos = 0;
  const msg = {};
  const readVarint = () => {
    let result = 0n, shift = 0n;
    while (pos < buf.length) {
      const b = buf[pos++];
      result |= BigInt(b & 0x7f) << shift;
      if ((b & 0x80) === 0) return result;
      shift += 7n;
    }
    return result;
  };
  while (pos < buf.length) {
    const key = Number(readVarint());
    const field = key >> 3, wire = key & 7;
    if (wire === 0) { readVarint(); }
    else if (wire === 2) {
      const len = Number(readVarint());
      const data = buf.subarray(pos, pos + len);
      pos += len;
      if (field === 2) msg.source = data.toString();
      else if (field === 3) msg.dest = data.toString();
      else if (field === 4) msg.namespace = data.toString();
      else if (field === 6) msg.payloadUtf8 = data.toString();
      else if (field === 7) msg.payloadBinary = Buffer.from(data);
    } else if (wire === 5) { pos += 4; }
    else if (wire === 1) { pos += 8; }
    else break;
  }
  return msg;
}

// ---------- frame crypto ----------
function nonce(frameId, ivMask) {
  const n = Buffer.alloc(16);
  n.writeUInt32BE(frameId >>> 0, 8);
  for (let i = 0; i < 16; i++) n[i] ^= ivMask[i];
  return n;
}

function splitH264(buf) {
  // Annex B -> one buffer per access unit (a slice starts a new frame)
  const nalus = [];
  let i = 0, start = -1;
  while (i < buf.length - 3) {
    if (buf[i] === 0 && buf[i + 1] === 0 && (buf[i + 2] === 1 || (buf[i + 2] === 0 && buf[i + 3] === 1))) {
      const sc = buf[i + 2] === 1 ? 3 : 4;
      if (start >= 0) nalus.push(buf.subarray(start, i));
      i += sc;
      start = i;
    } else i++;
  }
  if (start >= 0) nalus.push(buf.subarray(start));
  const frames = [];
  let cur = [];
  const isSlice = (n) => { const t = n[0] & 0x1f; return t === 1 || t === 5; };
  for (const n of nalus) {
    if (isSlice(n) && cur.some(isSlice)) { frames.push(cur); cur = []; }
    cur.push(n);
  }
  if (cur.length) frames.push(cur);
  return frames.map((frame) => {
    const parts = [];
    for (const n of frame) {
      const len = Buffer.alloc(4);
      len.writeUInt32BE(n.length, 0);
      parts.push(len, n);
    }
    const keyFrame = frame.some((n) => (n[0] & 0x1f) === 5); // IDR anywhere in the AU
    return { data: Buffer.concat(parts), keyFrame };
  });
}

function syntheticFrames(count) {
  // protocol-level frames; enough to prove the transport, not to decode
  const frames = [];
  for (let i = 0; i < count; i++) {
    const size = 400 + (i % 5) * 120;
    const data = Buffer.alloc(size);
    for (let j = 0; j < size; j++) data[j] = (i * 31 + j) & 0xff;
    frames.push({ data, keyFrame: i === 0 });
  }
  return frames;
}

function main() {
  const host = process.argv[2] || '127.0.0.1';
  const port = parseInt(process.argv[3] || '8009', 10);
  const args = process.argv.slice(4);
  const opt = (name, def) => {
    const i = args.indexOf(name);
    return i >= 0 ? args[i + 1] : def;
  };
  const h264Path = opt('--h264', null);
  const seconds = parseInt(opt('--seconds', '6'), 10);
  const size = (opt('--size', '720x1280')).split('x').map((v) => parseInt(v, 10));

  let frames;
  if (h264Path && fs.existsSync(h264Path)) {
    frames = splitH264(fs.readFileSync(h264Path));
    console.log(`[sender] ${frames.length} frames from ${h264Path}`);
  } else {
    frames = syntheticFrames(120);
    console.log('[sender] synthetic frames');
  }

  const aesKey = crypto.randomBytes(16);
  const ivMask = crypto.randomBytes(16);
  const ssrc = 545579;
  const pt = 96;
  let seq = 1;
  let frameId = 1;
  let sentFrames = 0;

  const socket = tls.connect({ host, port, rejectUnauthorized: false }, () => {
    console.log('[sender] TLS connected');
    // device auth
    const challenge = crypto.randomBytes(16);
    socket.write(encodeCastMessage({
      source: 'sender-0', dest: 'receiver-0',
      namespace: 'urn:x-cast:com.google.cast.tp.deviceauth',
      payloadBinary: pbBytes(1, challenge),
    }));
  });

  let transportId = null;
  let udp = null;
  let answered = false;

  const send = (source, dest, namespace, obj) => {
    socket.write(encodeCastMessage({ source, dest, namespace, payloadUtf8: JSON.stringify(obj) }));
  };

  let pending = Buffer.alloc(0);
  socket.on('data', (chunk) => {
    pending = Buffer.concat([pending, chunk]);
    while (pending.length >= 4) {
      const len = pending.readUInt32BE(0);
      if (pending.length < 4 + len) return;
      const body = pending.subarray(4, 4 + len);
      pending = pending.subarray(4 + len);
      const msg = decodeCastMessage(body);
      onMessage(msg);
    }
  });

  function onMessage(msg) {
    if (msg.namespace === 'urn:x-cast:com.google.cast.tp.deviceauth') {
      const cert = extractField(msg.payloadBinary, 2);
      const sig = extractField(msg.payloadBinary, 1);
      console.log(`[sender] device auth: cert ${cert ? cert.length : 0} bytes, signature ${sig ? sig.length : 0} bytes`);
      if (!cert || !sig) { fail('device auth reply incomplete'); return; }
      const verifier = crypto.createVerify('RSA-SHA256');
      verifier.update(authChallengeBuffer);
      verifier.update(cert);
      const key = new crypto.X509Certificate(cert).publicKey;
      console.log('[sender] signature verifies:', verifier.verify(key, sig));
      send('sender-0', 'receiver-0', 'urn:x-cast:com.google.cast.tp.connection', { type: 'CONNECT' });
      send('sender-0', 'receiver-0', 'urn:x-cast:com.google.cast.receiver',
        { type: 'LAUNCH', appId: MIRRORING_APP, requestId: 1 });
      return;
    }
    if (msg.namespace === 'urn:x-cast:com.google.cast.receiver' && msg.payloadUtf8) {
      const v = JSON.parse(msg.payloadUtf8);
      if (v.type === 'RECEIVER_STATUS') {
        const app = (v.status.applications || [])[0];
        if (app) {
          transportId = app.transportId;
          console.log('[sender] launched, transport', transportId);
          send('sender-0', transportId, 'urn:x-cast:com.google.cast.tp.connection', { type: 'CONNECT' });
          const offer = {
            type: 'OFFER',
            seqNum: 12345,
            offer: {
              castMode: 'mirroring',
              receiverGetStatus: true,
              supportedStreams: [{
                index: 0, type: 'video_source', codecName: 'h264', rtpProfile: 'cast',
                rtpPayloadType: pt, ssrc, targetDelay: 400, timeBase: '1/90000',
                maxFrameRate: '30000/1000', maxBitRate: 8000000,
                resolutions: [{ width: size[0], height: size[1] }],
                aesKey: aesKey.toString('hex'), aesIvMask: ivMask.toString('hex'),
                receiverRtcpEventLog: true,
              }],
            },
          };
          send('sender-0', transportId, 'urn:x-cast:com.google.cast.webrtc', offer);
        }
      }
      return;
    }
    if (msg.namespace === 'urn:x-cast:com.google.cast.webrtc' && msg.payloadUtf8) {
      const v = JSON.parse(msg.payloadUtf8);
      if (v.type === 'ANSWER') {
        if (v.result !== 'ok') { fail('receiver rejected the offer: ' + JSON.stringify(v.error)); return; }
        if (answered) return;
        answered = true;
        const udpPort = v.answer.udpPort;
        console.log('[sender] ANSWER ok, udp', udpPort, 'sendIndexes', JSON.stringify(v.answer.sendIndexes));
        console.log('[sender] constraints', JSON.stringify(v.answer.constraints && v.answer.constraints.video));
        udp = dgram.createSocket('udp4');
        stream(udpPort);
      }
      return;
    }
  }

  function extractField(buf, want) {
    let pos = 0;
    const readVarint = () => {
      let result = 0n, shift = 0n;
      while (pos < buf.length) {
        const b = buf[pos++];
        result |= BigInt(b & 0x7f) << shift;
        if ((b & 0x80) === 0) return Number(result);
        shift += 7n;
      }
      return -1;
    };
    while (pos < buf.length) {
      const key = readVarint();
      const field = key >> 3, wire = key & 7;
      if (wire === 2) {
        const len = readVarint();
        const data = buf.subarray(pos, pos + len);
        pos += len;
        if (field === want) return Buffer.from(data);
      } else if (wire === 0) readVarint();
      else return null;
    }
    return null;
  }

  function stream(udpPort) {
    const started = Date.now();
    const interval = 1000 / 25;
    const timer = setInterval(() => {
      if (Date.now() - started > seconds * 1000) {
        clearInterval(timer);
        console.log(`[sender] sent ${sentFrames} frames`);
        setTimeout(() => { try { socket.destroy(); } catch (e) {} process.exit(0); }, 500);
        return;
      }
      const frame = frames[sentFrames % frames.length];
      const cipher = crypto.createCipheriv('aes-128-ctr', aesKey, nonce(frameId, ivMask));
      const enc = Buffer.concat([cipher.update(frame.data), cipher.final()]);
      const chunk = 1024;
      const total = Math.max(1, Math.ceil(enc.length / chunk));
      for (let p = 0; p < total; p++) {
        const payload = enc.subarray(p * chunk, Math.min((p + 1) * chunk, enc.length));
        const header = Buffer.alloc(19);
        header[0] = 0x80;
        header[1] = ((p === total - 1 ? 0x80 : 0x00) | pt);
        header.writeUInt16BE(seq & 0xffff, 2);
        header.writeUInt32BE(((frameId << 16) | p) >>> 0, 4);
        header.writeUInt32BE(ssrc, 8);
        header[12] = frame.keyFrame ? 0x80 : 0x00;
        header[13] = frameId & 0xff;
        header.writeUInt16BE(p, 14);
        header.writeUInt16BE(total - 1, 16);
        header[18] = 0;
        udp.send(Buffer.concat([header, payload]), udpPort, host);
        seq++;
      }
      frameId++;
      sentFrames++;
    }, interval);
  }

  function fail(msg) {
    console.error('[sender] FAILED:', msg);
    process.exit(1);
  }

  let authChallengeBuffer = Buffer.alloc(0);
  socket.on('error', (e) => fail('socket error: ' + e.message));
  socket.on('close', () => { if (!answered) console.log('[sender] closed before ANSWER'); });

  // keep a copy of the challenge for signature verification
  const origWrite = socket.write.bind(socket);
  socket.write = (buf, ...rest) => {
    try {
      const msg = decodeCastMessage(buf.subarray(4));
      if (msg.namespace === 'urn:x-cast:com.google.cast.tp.deviceauth' && msg.payloadBinary) {
        authChallengeBuffer = extractField(msg.payloadBinary, 1) || Buffer.alloc(0);
      }
    } catch (e) {}
    return origWrite(buf, ...rest);
  };
}

main();
