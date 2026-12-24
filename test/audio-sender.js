// Test sender like a phone mirroring: CASTV2 launch -> OFFER with an h264 video
// stream AND an opus audio stream -> ANSWER -> RTP/UDP with AES-128-CTR.
// Video comes from an H.264 annex-B file, audio packets from a pre-extracted
// opus packet stream (see /tmp/oggpack.py).
const fs = require('fs');
const dgram = require('dgram');
const crypto = require('crypto');
const { Bonjour } = require('bonjour-service');
const { Client } = require('castv2-client');

const MIRRORING_APP = '0F5096E8';
const H264_FILE = process.env.H264_FILE || '/tmp/cast-test/sample.h264';
const AUDIO_FILE = process.env.AUDIO_FILE || '/tmp/cast-test/opus-packets.bin';
const FPS = 25;
const AUDIO_PACKET_MS = 20;
const RUN_MS = Number(process.env.RUN_MS || 8000);

function log(...a) {
  console.log('[mirror]', ...a);
}

function readPackets(file) {
  const buf = fs.readFileSync(file);
  const out = [];
  let i = 0;
  while (i + 4 <= buf.length) {
    const n = buf.readUInt32LE(i);
    i += 4;
    if (i + n > buf.length) break;
    out.push(buf.slice(i, i + n));
    i += n;
  }
  return out;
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

function castNonce(frameId, ivMask) {
  const nonce = Buffer.alloc(16);
  nonce.writeUInt32BE(frameId >>> 0, 8);
  for (let i = 0; i < 16; i++) nonce[i] ^= ivMask[i];
  return nonce;
}

const MAX_PACKET = 1024;

function run(host, port) {
  const frames = readAnnexBFrames(H264_FILE);
  const audioPackets = readPackets(AUDIO_FILE);
  log('video frames:', frames.length, 'audio packets:', audioPackets.length);

  const vKey = crypto.randomBytes(16);
  const vIv = crypto.randomBytes(16);
  const vSsrc = 545579 + Math.floor(Math.random() * 1000);
  const aKey = crypto.randomBytes(16);
  const aIv = crypto.randomBytes(16);
  const aSsrc = vSsrc + 5000;
  const vPt = 96;
  const aPt = 97;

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
              rtpPayloadType: vPt,
              ssrc: vSsrc,
              targetDelay: 400,
              timeBase: '1/90000',
              maxFrameRate: '30000/1000',
              maxBitRate: 8000000,
              resolutions: [{ width: 1280, height: 720 }],
              aesKey: vKey.toString('hex'),
              aesIvMask: vIv.toString('hex'),
              receiverRtcpEventLog: true,
            },
            {
              index: 1,
              type: 'audio_source',
              codecName: process.env.CODEC || 'opus',
              rtpProfile: 'cast',
              rtpPayloadType: aPt,
              ssrc: aSsrc,
              bitRate: 48000,
              sampleRate: 48000,
              channels: 2,
              timeBase: '1/48000',
              aesKey: aKey.toString('hex'),
              aesIvMask: aIv.toString('hex'),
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
          startStreaming(msg.answer.udpPort, msg.answer.sendIndexes);
        }
      });

      client.client.send('sender-0', transportId, 'urn:x-cast:com.google.cast.webrtc', JSON.stringify(offer));
      log('OFFER sent (video ssrc=' + vSsrc + ' pt=' + vPt + ', audio ssrc=' + aSsrc + ' pt=' + aPt + ')');

      function startStreaming(udpPort, sendIndexes) {
        log('receiver sendIndexes:', JSON.stringify(sendIndexes));
        const sock = dgram.createSocket('udp4');
        let vSeq = 1;
        let frameId = 1;
        let aSeq = 1;
        let aFrame = 1;
        let vSent = 0;
        let aSent = 0;
        const started = Date.now();

        const vt = setInterval(() => {
          const plain = frames[vSent % frames.length];
          const cipher = crypto.createCipheriv('aes-128-ctr', vKey, castNonce(frameId, vIv));
          const enc = Buffer.concat([cipher.update(plain), cipher.final()]);
          const total = Math.max(1, Math.ceil(enc.length / MAX_PACKET));
          const keyFrame = (plain[4] & 0x1f) === 5;
          for (let p = 0; p < total; p++) {
            const slice = enc.slice(p * MAX_PACKET, Math.min((p + 1) * MAX_PACKET, enc.length));
            const header = Buffer.alloc(12);
            header[0] = 0x80;
            header[1] = (p === total - 1 ? 0x80 : 0x00) | vPt;
            header.writeUInt16BE(vSeq & 0xffff, 2);
            header.writeUInt32BE(((frameId << 16) | p) >>> 0, 4);
            header.writeUInt32BE(vSsrc, 8);
            const cast = Buffer.alloc(7);
            cast[0] = keyFrame ? 0x80 : 0x00;
            cast[1] = frameId & 0xff;
            cast.writeUInt16BE(p, 2);
            cast.writeUInt16BE(total - 1, 4);
            sock.send(Buffer.concat([header, cast, slice]), udpPort, host);
            vSeq++;
          }
          vSent++;
          frameId++;
        }, Math.round(1000 / FPS));

        const at = setInterval(() => {
          const plain = audioPackets[aSent % audioPackets.length];
          const cipher = crypto.createCipheriv('aes-128-ctr', aKey, castNonce(aFrame, aIv));
          const enc = Buffer.concat([cipher.update(plain), cipher.final()]);
          const header = Buffer.alloc(12);
          header[0] = 0x80;
          header[1] = 0x80 | aPt;
          header.writeUInt16BE(aSeq & 0xffff, 2);
          header.writeUInt32BE((aFrame << 16) >>> 0, 4);
          header.writeUInt32BE(aSsrc, 8);
          const cast = Buffer.alloc(7);
          cast[0] = 0x00;
          cast[1] = aFrame & 0xff;
          cast.writeUInt16BE(0, 2);
          cast.writeUInt16BE(0, 4);
          sock.send(Buffer.concat([header, cast, enc]), udpPort, host);
          aSeq++;
          aSent++;
          aFrame++;
        }, AUDIO_PACKET_MS);

        const done = setInterval(() => {
          if (Date.now() - started > RUN_MS) {
            clearInterval(vt);
            clearInterval(at);
            clearInterval(done);
            log('sent video frames', vSent, 'audio packets', aSent);
            sock.close();
            setTimeout(() => process.exit(0), 1500);
          }
        }, 200);
      }
    });
  });
}
