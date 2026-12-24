'use strict';
// Her computer's screen for the stub server, as the front sends it (rs/crates/screen-view): one WebSocket that opens like a screen without a password and then
// sends pictures. A drawn desktop with one thing that moves; no real screen. A mode that is a number closes the view with that code instead, and
// `front:<port>|<cookie>|<origin>` hands both lines to a real front on this machine (a real VNC server and a real hand behind it).
// The line for taking over (/api/novie-screen/hand) asks for no passkey here: `hand(<word>)` decides what it says, and what the page sends is kept to be looked at.
const crypto = require('node:crypto');
const net = require('node:net');

const W = 1280, H = 800;
const CORNERS = [[0, 0, [240, 60, 60]], [W - 40, 0, [60, 200, 90]], [0, H - 40, [70, 120, 250]], [W - 40, H - 40, [250, 190, 40]]];
const FORMAT = [32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 0, 8, 16, 0, 0, 0];
const u16 = (n) => [n >> 8, n & 255];
const u32 = (n) => [n >>> 24, (n >> 16) & 255, (n >> 8) & 255, n & 255];

function desktop() {
  const px = Buffer.alloc(W * H * 4, 255);
  const box = (x, y, w, h, c) => {
    for (let j = Math.max(0, y); j < Math.min(H, y + h); j += 1) for (let i = Math.max(0, x); i < Math.min(W, x + w); i += 1) { const o = (j * W + i) * 4; px[o] = c[0]; px[o + 1] = c[1]; px[o + 2] = c[2]; }
  };
  for (let y = 0; y < H; y += 1) box(0, y, W, 1, [40 + (y >> 4), 70 + (y >> 4), 78 + (y >> 5)]);
  box(90, 50, 1100, 690, [250, 249, 245]);
  box(90, 50, 1100, 40, [34, 48, 42]);
  box(210, 59, 620, 22, [58, 74, 67]);
  for (const [i, c] of [[240, 123, 110], [224, 178, 92], [108, 192, 139]].entries()) box(106 + i * 24, 63, 14, 14, c);
  box(150, 130, 460, 26, [35, 32, 26]);
  for (let i = 0; i < 9; i += 1) box(150, 190 + i * 34, 520 - ((i * 97) % 190), 12, [120, 118, 110]);
  box(740, 130, 390, 260, [207, 230, 216]);
  for (let i = 0; i < 260; i += 1) box(740, 390 - (i >> 1), Math.min(390, Math.round(390 * Math.sqrt(i / 260))), 1, [141, 187, 143]);
  box(840, 250, 70, 60, [233, 201, 160]);
  box(740, 430, 180, 44, [109, 91, 208]);
  // Something in every corner, as her panel and her clock are: a corner that is cut off shows.
  for (const [x, y, c] of CORNERS) { box(x, y, 40, 40, c); box(x + 14, y + 14, 12, 12, [255, 255, 255]); }
  return { px, box };
}
const rect = (px, x, y, w, h) => {
  const rows = [Buffer.from([0, 0, ...u16(1), ...u16(x), ...u16(y), ...u16(w), ...u16(h), 0, 0, 0, 0])];
  for (let j = y; j < y + h; j += 1) rows.push(px.subarray((j * W + x) * 4, (j * W + x + w) * 4));
  return Buffer.concat(rows);
};
const frame = (op, body) => {
  const head = body.length < 126 ? [body.length] : body.length < 65536 ? [126, ...u16(body.length)] : [127, 0, 0, 0, 0, ...u32(body.length)];
  return Buffer.concat([Buffer.from([0x80 | op, ...head]), body]);
};

module.exports = (first) => {
  let mode = first || '';
  let heard = 0;
  let hand = 'yours';
  const held = new Set();
  const done = [];
  const tell = (s, o) => s.write(frame(1, Buffer.from(JSON.stringify(o))));
  const open = new Set();
  const close = (s, code) => { s.write(frame(8, Buffer.from(u16(code)))); s.end(); };
  return {
    on: !!first,
    heard: () => heard,
    /** `yours`: the next one gets it at once. Anything else as JSON is said to whoever has it (or to the next one). Returns the messages so far, in hex. */
    hand(word) { hand = word || hand; if (word && word !== 'yours') for (const s of [...held]) { tell(s, JSON.parse(word)); if (word.includes('over')) s.end(); } return done.splice(0); },
    set(next) { mode = String(next); if (/^\d+$/.test(mode)) for (const s of [...open]) close(s, Number(mode)); },
    upgrade(req, s) {
      const { pathname } = new URL(req.url, 'http://h');
      if (!mode || !['/api/novie-screen/live', '/api/novie-screen/hand'].includes(pathname)) return void s.destroy();
      if (mode.startsWith('front:')) {
        const [port, cookie, origin] = mode.slice(6).split('|');
        const up = net.connect(Number(port), '127.0.0.1', () => {
          up.write(`GET ${req.url} HTTP/1.1\r\nhost: front.test\r\nconnection: Upgrade\r\nupgrade: websocket\r\nsec-websocket-version: 13\r\nsec-websocket-key: ${req.headers['sec-websocket-key']}\r\ncookie: ${cookie}\r\norigin: ${origin}\r\nsec-fetch-site: same-origin\r\n\r\n`);
          s.pipe(up).pipe(s);
        });
        for (const x of [s, up]) x.on('error', () => { s.destroy(); up.destroy(); });
        return;
      }
      const accept = crypto.createHash('sha1').update(req.headers['sec-websocket-key'] + '258EAFA5-E914-47DA-95CA-C5AB0DC85B11').digest('base64');
      s.write(`HTTP/1.1 101 Switching Protocols\r\nupgrade: websocket\r\nconnection: Upgrade\r\nsec-websocket-accept: ${accept}\r\n\r\n`);
      s.on('error', () => {});
      if (pathname.endsWith('/hand')) {
        held.add(s);
        s.on('close', () => held.delete(s));
        s.on('data', (d) => {
          // One small frame after the other, as the page sends them.
          for (let at = 0; at + 6 <= d.length;) {
            const n = d[at + 1] & 127, head = n === 126 ? 4 : 2, len = n === 126 ? d.readUInt16BE(at + 2) : n;
            const mask = d.subarray(at + head, at + head + 4), body = Buffer.from(d.subarray(at + head + 4, at + head + 4 + len).map((x, i) => x ^ mask[i & 3]));
            if ((d[at] & 15) === 8) s.end(); else done.push(body.toString('hex'));
            if (body[0] === 6) { tell(s, { over: 'gave-back' }); s.end(); }
            at += head + 4 + len;
          }
        });
        if (hand === 'yours') tell(s, { yours: 300 }); else if (hand !== 'wait') { tell(s, JSON.parse(hand)); s.end(); }
        return;
      }
      if (mode !== 'live') return void close(s, Number(mode));
      open.add(s);
      s.on('data', (d) => { heard += d.length; if ((d[0] & 15) === 8) s.end(); });
      const { px, box } = desktop();
      s.write(frame(2, Buffer.concat([Buffer.from([...Buffer.from('RFB 003.008\n'), 1, 1, 0, 0, 0, 0, ...u16(W), ...u16(H), ...FORMAT, ...u32(6)]), Buffer.from('screen')])));
      const all = rect(px, 0, 0, W, H);
      for (let i = 0; i < all.length; i += 65536) s.write(frame(2, all.subarray(i, i + 65536)));
      let x = 0;
      const tick = setInterval(() => {
        const y = 600, w = 1040;
        box(150, y, w - 60, 30, [250, 249, 245]);
        x = (x + 14) % (w - 100);
        box(150 + x, y, 30, 30, [217, 115, 143]);
        s.write(frame(2, rect(px, 150, y, w - 60, 30)));
      }, 120);
      s.on('close', () => { clearInterval(tick); open.delete(s); });
    },
  };
};
