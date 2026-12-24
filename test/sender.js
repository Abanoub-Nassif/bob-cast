// A real third-party Cast sender (castv2-client) used to test our Rust receiver.
const { Bonjour } = require('bonjour-service');
const { Client, DefaultMediaReceiver } = require('castv2-client');

const MIRRORING_APP = '0F5096E8';
const MEDIA_URL = process.env.MEDIA_URL || 'http://127.0.0.1:8081/sample.mp4';

function log(...a) {
  console.log('[sender]', ...a);
}

const bonjour = new Bonjour();
let started = false;
const browser = bonjour.find({ type: 'googlecast' });
browser.on('up', (svc) => {
  log('DISCOVERED', JSON.stringify({ name: svc.name, host: svc.host, port: svc.port, addresses: svc.addresses, txt: svc.txt }));
  if (started) return;
  started = true;
  const host = (svc.addresses || []).find((a) => a.includes('.')) || svc.host;
  phase1(host, svc.port, svc.txt || {});
});

setTimeout(() => {
  if (!started) {
    log('NO DEVICE FOUND');
    process.exit(2);
  }
}, 9000);

function phase1(host, port, txt) {
  const client = new Client();
  client.on('error', (e) => log('CLIENT ERR', e.message));
  client.on('status', (s) => log('RECEIVER_STATUS EVENT', JSON.stringify(s)));

  client.connect({ host, port }, () => {
    log('CONNECTED', host + ':' + port, 'device id from TXT:', txt.id);

    client.getStatus((err, status) => {
      if (err) return log('GET_STATUS ERR', err.message);
      log('GET_STATUS OK applications=', JSON.stringify(status.applications));

      client.launch(DefaultMediaReceiver, (err2, player) => {
        if (err2) return log('LAUNCH ERR', err2.message);
        log('LAUNCHED Default Media Receiver transportId=', player.session.transportId);

        player.on('status', (s) => log('PLAYER STATUS', JSON.stringify(s)));
        player.load({ contentId: MEDIA_URL, contentType: 'video/mp4', streamType: 'BUFFERED' }, (err3, res) => {
          if (err3) return log('LOAD ERR', err3.message);
          log('LOAD OK mediaSessionId=', res.mediaSessionId, 'state=', res.playerState);

          player.getStatus((err4, st) => {
            log('MEDIA GET_STATUS', err4 ? err4.message : JSON.stringify(st));
            player.pause((err5) => {
              log('PAUSE', err5 ? err5.message : 'ok');
              player.getStatus((e6, s6) => {
                log('MEDIA GET_STATUS after pause:', e6 ? e6.message : JSON.stringify(s6));
                client.close();
                log('phase 1 closed');
                setTimeout(() => phase2(host, port), 800);
              });
            });
          });
        });
      });
    });
  });
}

// Phase 2: launch the mirroring app and push a webrtc OFFER over the same channel.
// NOTE: the SDP below is hand-written. It proves the message path, not a phone's real offer.
function phase2(host, port) {
  const client = new Client();
  client.on('error', (e) => log('CLIENT ERR (mirror)', e.message));
  client.connect({ host, port }, () => {
    client.receiver.launch(MIRRORING_APP, (err, sessions) => {
      if (err) return log('MIRROR LAUNCH ERR', err.message);
      const session = sessions.filter((s) => s.appId === MIRRORING_APP)[0];
      log('LAUNCHED MIRRORING app transportId=', session.transportId);
      const offer = {
        type: 'OFFER',
        seqNum: 0,
        offer: {
          type: 'offer',
          sdp:
            'v=0\r\no=- 1 1 IN IP4 127.0.0.1\r\ns=-\r\nt=0 0\r\na=group:BUNDLE 0 1\r\n' +
            'm=video 9 UDP/TLS/RTP/SAVPF 96\r\nc=IN IP4 0.0.0.0\r\na=rtcp-mux\r\na=sendonly\r\n' +
            'a=rtpmap:96 H264/90000\r\na=fmtp:96 profile-level-id=42e01f;packetization-mode=1\r\n' +
            'm=audio 9 UDP/TLS/RTP/SAVPF 97\r\nc=IN IP4 0.0.0.0\r\na=rtcp-mux\r\na=sendonly\r\n' +
            'a=rtpmap:97 OPUS/48000/2\r\n',
        },
        senderId: 'sender-0',
      };
      client.client.send('sender-0', session.transportId, 'urn:x-cast:com.google.cast.webrtc', JSON.stringify(offer));
      log('SENT webrtc OFFER (synthetic sdp, protocol-path check)');
      setTimeout(() => {
        log('DONE');
        process.exit(0);
      }, 2500);
    });
  });
}
