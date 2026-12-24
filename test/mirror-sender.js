// Test sender that behaves like a phone doing screen mirroring:
// CASTV2 launch of the mirroring app -> OFFER with cast-streaming streams ->
// ANSWER -> RTP over UDP with AES-128-CTR encrypted H.264 frames.
const fs = require('fs');
const dgram = require('dgram');
const crypto = require('crypto');
const { Bonjour } = require('bonjour-service');
const { Client } = require('castv2-client');

const MIRRORING_APP = '0F5096E8';
const H264_FILE = process.env.H264_FILE || '/workspace/cast-spike/test/sample.h264';
const FPS = 25;

function log(...a) {
  console.log('[mirror]', ...a);
}

const bonjour = new Bonjour();
let started = false;
const browser = bonjour.find({ type: 'googlecast' });
browser.on('up', (svc) => {
  if (started) return;
  started = true;
  const host = (svc.addresses || []).find((a) => a.includes('.')) || svc.host;
  log('device found:', svc.name, host + ':' + svc.port);
  run(host, svc.port);
});
setTimeout(() => {
  if (!started) {
    log('NO DEVICE FOUND');
    process.exit(2);
  }
}, 9000);

// ---- H.264 access units (Annex B in, AVCC out) ----------------------------
function readAnnexBFrames(file) {
  const buf = fs.readFileSync(file);
  const nalus = [];
  let i = 0;
  let start = -1;
  while (i < buf.length - 3) {
    if (buf[i] === 0 && buf[i + 1] === 0 && (buf[i + 2] === 1 || (buf[i + 2] === 0 && buf[i + 3] === 1))) {
      const scLen = buf[i + 2] === 1 ? 3 : 4;
      if (start >= 0) nalus.push(buf.slice(start, i));
      i += scLen;
      start = i;
    } else {
      i++;
    }
  }
  if (start >= 0) nalus.push(buf.slice(start));
  // group NALUs into access units: a slice (type 1 or 5) starts a new frame
  const frames = [];
  let cur = [];
  for (const n of nalus) {
    const type = n[0] & 0x1f;
    if ((type === 1 || type === 5) && cur.some((x) => ((x[0] & 0x1f) === 1 || (x[0] & 0x1f) === 5))) {
      frames.push(cur);
      cur = [];
    }
    cur.push(n);
  }
  if (cur.length) frames.push(cur);
  // AVCC: 4-byte big-endian length before each NALU
  return frames.map((frame) => {
    const parts = [];
    for (const n of frame) {
      const len = Buffer.alloc(4);
      len.writeUInt32BE(n.length, 0);
      parts.push(len, n);
    }
    return Buffer.concat(parts);
  });
}

// ---- cast streaming -------------------------------------------------------
function castNonce(frameId, ivMask) {
  const nonce = Buffer.alloc(16);
  nonce.writeUInt32BE(frameId >>> 0, 8);
  for (let i = 0; i < 16; i++) nonce[i] ^= ivMask[i];
  return nonce;
}

const MAX_PACKET = 1024;

function run(host, port) {
  const frames = readAnnexBFrames(H264_FILE);
  log('frames parsed from file:', frames.length);

  const aesKey = crypto.randomBytes(16);
  const aesIvMask = crypto.randomBytes(16);
  const ssrc = 545579 + Math.floor(Math.random() * 1000);
  const payloadType = 96;

  const client = new Client();
  client.on('error', (e) => log('client error', e.message));
  client.connect({ host, port }, () => {
    client.receiver.launch(MIRRORING_APP, (err, sessions) => {
      if (err) return log('launch error', err.message);
      const session = sessions.filter((s) => s.appId === MIRRORING_APP)[0];
      const transportId = session.transportId;
      log('mirroring app launched, transport', transportId);

      const offer = {
        type: 'OFFER',
        seqNum: 12345,
        offer: {
          castMode: 'mirroring',
          receiverGetStatus: true,
          supportedStreams: [
            {
              index: 0,
              type: 'video_source',
              codecName: 'h264',
              rtpProfile: 'cast',
              rtpPayloadType: payloadType,
              ssrc: ssrc,
              targetDelay: 400,
              timeBase: '1/90000',
              maxFrameRate: '30000/1000',
              maxBitRate: 8000000,
              resolutions: [{ width: 1280, height: 720 }],
              aesKey: aesKey.toString('hex'),
              aesIvMask: aesIvMask.toString('hex'),
              receiverRtcpEventLog: true,
            },
          ],
        },
      };

      let answerSeen = false;
      client.client.on('message', (sourceId, destinationId, namespace, data) => {
        if (namespace !== 'urn:x-cast:com.google.cast.webrtc') return;
        let msg;
        try {
          msg = JSON.parse(data);
        } catch (e) {
          return;
        }
        if (msg.type === 'ANSWER' && !answerSeen) {
          answerSeen = true;
          log('ANSWER received:', JSON.stringify(msg));
          if (msg.result !== 'ok') {
            log('receiver rejected the offer:', JSON.stringify(msg.error));
            process.exit(1);
          }
          const udpPort = msg.answer.udpPort;
          startStreaming(udpPort);
        }
        if (msg.type === 'ICE_CANDIDATE' || msg.type === 'CAPABILITIES') {
          log('extra message:', msg.type);
        }
      });

      client.client.send('sender-0', transportId, 'urn:x-cast:com.google.cast.webrtc', JSON.stringify(offer));
      log('OFFER sent (h264 ssrc=' + ssrc + ', pt=' + payloadType + ')');

      function startStreaming(udpPort) {
        const sock = dgram.createSocket('udp4');
        let seq = 1;
        let frameId = 1;
        const started = Date.now();
        let sent = 0;

        const timer = setInterval(() => {
          const idx = sent % frames.length;
          const plain = frames[idx];
          const cipher = crypto.createCipheriv('aes-128-ctr', aesKey, castNonce(frameId, aesIvMask));
          const enc = Buffer.concat([cipher.update(plain), cipher.final()]);

          const total = Math.max(1, Math.ceil(enc.length / MAX_PACKET));
          const keyFrame = (plain[4] & 0x1f) === 5;
          for (let p = 0; p < total; p++) {
            const slice = enc.slice(p * MAX_PACKET, Math.min((p + 1) * MAX_PACKET, enc.length));
            const header = Buffer.alloc(12);
            header[0] = 0x80;
            header[1] = (p === total - 1 ? 0x80 : 0x00) | payloadType;
            header.writeUInt16BE(seq & 0xffff, 2);
            const ts = ((frameId << 16) | p) >>> 0;
            header.writeUInt32BE(ts, 4);
            header.writeUInt32BE(ssrc, 8);
            const cast = Buffer.alloc(7);
            cast[0] = keyFrame ? 0x80 : 0x00;
            cast[1] = frameId & 0xff;
            cast.writeUInt16BE(p, 2);
            cast.writeUInt16BE(total - 1, 4);
            cast[6] = 0;
            sock.send(Buffer.concat([header, cast, slice]), udpPort, host);
            seq++;
          }
          sent++;
          frameId++;
          if (Date.now() - started > 8000) {
            clearInterval(timer);
            log('sent', sent, 'frames to udp', udpPort, '- done');
            sock.close();
            setTimeout(() => process.exit(0), 1500);
          }
        }, Math.round(1000 / FPS));
      }
    });
  });
}
