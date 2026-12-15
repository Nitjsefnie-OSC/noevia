'use strict';
// L20: two-factor sign-in (TOTP). The Settings section (turn on with a QR the page draws, keep the recovery codes, turn off with a code)
// and the sign-in's code step, rendered in jsdom against a stand-in server that answers like the real routes
// (rs/crates/server-account/src/mfa.rs). The QR encoder is read back by an independent decoder written here from the spec.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const SECRET = 'JBSWY3DPEHPK3PXP';
const URI = `otpauth://totp/Noevia:sam?secret=${SECRET}&issuer=Noevia&algorithm=SHA1&digits=6&period=30`;
const CODES = Array.from({ length: 10 }, (_, i) => `abcd${i}-efgh${i}`);
const USER = { id: 'u1', username: 'sam', displayName: 'Sam', role: 'member', disabled: false, diaryEnabled: true, onboarded: true };
const BAD = () => json({ error: 'That code is not right.' }, 400);

function mfaWorld(over = {}) {
  const st = { enabled: false, remaining: 0, goodCode: '123456', ...over };
  const handler = (rel, method, body) => {
    if (rel === '/api/auth/mfa' && method === 'GET') return { enabled: st.enabled, pending: false, recoveryRemaining: st.remaining, enabledAt: st.enabled ? 1 : null };
    if (rel === '/api/auth/mfa/enroll' && method === 'POST') return { secret: SECRET, otpauthUri: URI, issuer: 'Noevia', account: 'sam', algorithm: 'SHA1', digits: 6, period: 30 };
    if (rel === '/api/auth/mfa/confirm' && method === 'POST') { if (body.code !== st.goodCode) return BAD(); st.enabled = true; st.remaining = 10; return { enabled: true, recoveryCodes: CODES }; }
    if (rel === '/api/auth/mfa/disable' && method === 'POST') { if (body.code !== st.goodCode) return BAD(); st.enabled = false; st.remaining = 0; return { enabled: false, pending: false, recoveryRemaining: 0, enabledAt: null }; }
    return undefined;
  };
  return { st, handler };
}

const button = (d, text) => d.qa('button').find((b) => b.textContent.trim() === text);
const submit = async (d, form) => { await d.act(async () => { form.dispatchEvent(new d.w.Event('submit', { bubbles: true, cancelable: true })); }); await d.settle(); };

async function mountSection(d, statuses = []) {
  const { MfaSection } = await d.ssr('/src/v2/shell/MfaSection.tsx');
  await d.mount(d.React.createElement(MfaSection, { username: 'sam', onStatus: (m) => statuses.push(m) }));
  await d.settle();
}

test('turning it on: the page draws the QR from the link, shows the key, takes the code and shows the recovery codes once', async () => {
  const { handler, st } = mfaWorld();
  const statuses = [];
  await withDom(server, { handler }, async (d) => {
    await mountSection(d, statuses);
    assert.match(d.text(), /Two-factor sign-in/);
    assert.match(d.text(), /Off\. Your password \(or a passkey\) is enough to sign in\./);
    await d.click(button(d, 'Set up two-factor sign-in'));
    await d.settle();
    assert.deepEqual(d.requests.filter((r) => r.method === 'POST').map((r) => r.url), ['/api/auth/mfa/enroll']);
    const qr = d.q('svg[data-qr]');
    assert.ok(qr, 'a QR is drawn in the page');
    assert.equal(qr.getAttribute('aria-label'), 'QR code for your authenticator app');
    assert.ok(qr.querySelector('path').getAttribute('d').length > 500, 'with modules in it');
    assert.equal(d.q('[data-mfa-key]').textContent, SECRET, 'the key is there to type by hand');
    assert.equal(d.requests.filter((r) => /qr|chart|google/i.test(r.url)).length, 0, 'nothing is fetched to draw it');

    // A wrong code keeps the form and says so beside it.
    await d.setValue(d.q('[data-mfa-enrol] input'), '000000');
    await submit(d, d.q('[data-mfa-enrol]'));
    assert.match(d.q('[data-mfa-enrol] [role="alert"]').textContent, /That code is not right\./);
    assert.equal(d.q('[data-mfa-codes]'), null);

    // The right one turns it on and shows the ten codes, once.
    await d.setValue(d.q('[data-mfa-enrol] input'), '123456');
    await submit(d, d.q('[data-mfa-enrol]'));
    assert.deepEqual(d.requests.filter((r) => r.url === '/api/auth/mfa/confirm').pop().body, { code: '123456' });
    assert.equal(d.qa('[data-recovery-code]').length, 10);
    assert.equal(d.qa('[data-recovery-code]')[0].textContent, 'abcd0-efgh0');
    assert.ok(button(d, 'Download codes') && button(d, 'Copy codes'));
    assert.ok(statuses.includes('Two-factor sign-in is on.'));
    const done = button(d, 'Done');
    assert.equal(done.disabled, true, 'Done waits for "I have saved these codes"');
    await d.click(d.q('[data-mfa-codes] input[type="checkbox"]'));
    assert.equal(button(d, 'Done').disabled, false);
    await d.click(button(d, 'Done'));
    await d.settle();
    assert.equal(d.q('[data-mfa-codes]'), null, 'the codes are gone and not fetched again');
    assert.match(d.text(), /On\. A code is asked for at every password sign-in\./);
    assert.match(d.text(), /Recovery codes left: 10/);
    assert.equal(st.enabled, true);
  });
});

test('the recovery codes download as a plain text file, one per line', async () => {
  const { handler } = mfaWorld();
  await withDom(server, { handler }, async (d) => {
    const { recoveryFileText } = await d.ssr('/src/v2/shell/MfaSection.tsx');
    assert.equal(recoveryFileText('Header.', ['a-b', 'c-d']), 'Header.\n\na-b\nc-d\n');
    let made = null;
    const realCreate = URL.createObjectURL; const realRevoke = URL.revokeObjectURL;
    URL.createObjectURL = (blob) => { made = blob; return 'blob:x'; };
    URL.revokeObjectURL = () => {};
    d.restoreUrl = () => { URL.createObjectURL = realCreate; URL.revokeObjectURL = realRevoke; };
    let clicked = '';
    d.w.HTMLAnchorElement.prototype.click = function () { clicked = this.download; };
    await mountSection(d);
    await d.click(button(d, 'Set up two-factor sign-in'));
    await d.settle();
    await d.setValue(d.q('[data-mfa-enrol] input'), '123456');
    await submit(d, d.q('[data-mfa-enrol]'));
    await d.click(button(d, 'Download codes'));
    await d.settle();
    assert.equal(clicked, 'noevia-recovery-codes.txt');
    const blobText = await made.text();
    d.restoreUrl();
    assert.match(blobText, /^Noevia recovery codes for sam\. Each code works once\.\n\nabcd0-efgh0\n/);
  });
});

test('turning it off needs a code: a wrong one is refused beside the field, the right one turns it off', async () => {
  const { handler, st } = mfaWorld({ enabled: true, remaining: 7 });
  const statuses = [];
  await withDom(server, { handler }, async (d) => {
    await mountSection(d, statuses);
    assert.match(d.text(), /Recovery codes left: 7/);
    await d.click(button(d, 'Turn off'));
    assert.match(d.text(), /Enter a current code from the app, or one of your recovery codes/);
    await d.setValue(d.q('[data-mfa-off] input'), '');
    await submit(d, d.q('[data-mfa-off]'));
    assert.match(d.q('[data-mfa-off] [role="alert"]').textContent, /Enter the 6-digit code\./);
    assert.equal(d.requests.filter((r) => r.url === '/api/auth/mfa/disable').length, 0, 'nothing is sent without a code');
    await d.setValue(d.q('[data-mfa-off] input'), '999999');
    await submit(d, d.q('[data-mfa-off]'));
    assert.match(d.q('[data-mfa-off] [role="alert"]').textContent, /That code is not right\./);
    assert.equal(st.enabled, true);
    await d.setValue(d.q('[data-mfa-off] input'), '123456');
    await submit(d, d.q('[data-mfa-off]'));
    assert.equal(st.enabled, false);
    assert.match(d.text(), /Off\. Your password/);
    assert.ok(statuses.includes('Two-factor sign-in is off.'));
  });
});

// ---- sign-in ----------------------------------------------------------------------------------------------------------

function loginWorld(over = {}) {
  const st = { signedIn: false, mfaCode: '654321', expire: false, ...over };
  const handler = (rel, method, body) => {
    if (rel === '/api/setup/status') return { configured: true, publicOrigin: '' };
    if (rel === '/api/auth/session') return st.signedIn ? { user: USER } : json({ error: 'not signed in' }, 401);
    if (rel === '/api/auth/login/password' && method === 'POST') return { mfaRequired: true, mfaToken: 'tok-1', methods: ['totp', 'recovery'] };
    if (rel === '/api/auth/login/mfa' && method === 'POST') {
      if (st.expire) return json({ error: 'sign-in failed' }, 401);
      if (body.code !== st.mfaCode) return BAD();
      st.signedIn = true;
      return { user: USER };
    }
    if (rel === '/api/auth/logout') { st.signedIn = false; return { ok: true }; }
    return undefined;
  };
  return { st, handler };
}

async function mountGate(d) {
  const { SessionGate } = await d.ssr('/src/v2/data/session.tsx');
  const { SignIn } = await d.ssr('/src/v2/shell/SignIn.tsx');
  const h = d.React.createElement;
  await d.mount(h(SessionGate, { signIn: (p) => h(SignIn, p) }, h('p', { id: 'app' }, 'APP')));
  await d.settle();
}
async function passwordStep(d) {
  await d.setValue(d.qa('input').find((i) => i.autocomplete.includes('username')), 'sam');
  await d.setValue(d.qa('input').find((i) => i.autocomplete === 'current-password'), 'a long enough password');
  await submit(d, d.q('form'));
}
const heading = (d) => d.q('h1')?.textContent ?? '';
const codeInput = (d) => d.q('input[name="mfa-code"], input[name="mfa-recovery"]');

test('a password sign-in on an account with two-factor on waits for the code, and the code opens the app', async () => {
  const { handler } = loginWorld();
  await withDom(server, { handler }, async (d) => {
    await mountGate(d);
    assert.match(heading(d), /Sign in to Noevia/);
    await passwordStep(d);
    assert.match(heading(d), /Enter your code/);
    assert.match(d.text(), /Open your authenticator app and enter the 6-digit code it shows for Noevia\./);
    assert.equal(d.q('#app'), null, 'no session yet: the app stays closed');
    assert.equal(codeInput(d).getAttribute('autocomplete'), 'one-time-code');
    assert.equal(codeInput(d).inputMode, 'numeric');

    // Nothing typed: asked for, nothing sent. Wrong: said so, still here, the code box emptied. Right: in.
    await submit(d, d.q('form'));
    assert.match(d.q('[role="alert"]').textContent, /Enter the 6-digit code\./);
    assert.equal(d.requests.filter((r) => r.url === '/api/auth/login/mfa').length, 0);
    await d.setValue(codeInput(d), '111111');
    await submit(d, d.q('form'));
    assert.match(heading(d), /Enter your code/);
    assert.match(d.q('[role="alert"]').textContent, /That code is not right\./);
    assert.equal(codeInput(d).value, '');
    await d.setValue(codeInput(d), '654321');
    await submit(d, d.q('form'));
    assert.deepEqual(d.requests.filter((r) => r.url === '/api/auth/login/mfa').pop().body, { mfaToken: 'tok-1', code: '654321' });
    assert.equal(d.q('#app')?.textContent, 'APP');
  });
});

test('a recovery code can be used instead, and "Back to sign in" returns to the password', async () => {
  const { handler } = loginWorld({ mfaCode: 'abcde-fghij' });
  await withDom(server, { handler }, async (d) => {
    await mountGate(d);
    await passwordStep(d);
    await d.click(button(d, 'Use a recovery code instead'));
    assert.ok(d.q('input[name="mfa-recovery"]'));
    assert.match(d.text(), /Each recovery code works once\./);
    await d.setValue(d.q('input[name="mfa-recovery"]'), 'abcde-fghij');
    await submit(d, d.q('form'));
    assert.equal(d.q('#app')?.textContent, 'APP');
  });
  await withDom(server, { handler: loginWorld().handler }, async (d) => {
    await mountGate(d);
    await passwordStep(d);
    await d.click(button(d, 'Back to sign in'));
    assert.match(heading(d), /Sign in to Noevia/);
    assert.equal(d.q('#app'), null);
  });
});

test('a sign-in that timed out sends the person back to the password with a plain note', async () => {
  const { handler } = loginWorld({ expire: true });
  await withDom(server, { handler }, async (d) => {
    await mountGate(d);
    await passwordStep(d);
    await d.setValue(codeInput(d), '654321');
    await submit(d, d.q('form'));
    assert.match(heading(d), /Sign in to Noevia/);
    assert.match(d.text(), /That sign-in timed out\. Enter your password again\./);
  });
});

// ---- the QR encoder, read back --------------------------------------------------------------------------------------------

/** An independent QR reader written from the standard: format info, unmasking, the zigzag, de-interleaving, Reed-Solomon check, byte-mode decode. */
function decodeQr(m) {
  const size = m.length; const version = (size - 17) / 4;
  const bits = (y, x) => (m[y][x] ? 1 : 0);
  // Format info (two copies must agree and be a valid BCH word).
  const f1 = []; for (let i = 0; i <= 5; i++) f1.push(bits(i, 8)); f1.push(bits(7, 8), bits(8, 8), bits(8, 7)); for (let i = 9; i < 15; i++) f1.push(bits(8, 14 - i));
  const f2 = []; for (let i = 0; i < 8; i++) f2.push(bits(8, size - 1 - i)); for (let i = 8; i < 15; i++) f2.push(bits(size - 15 + i, 8));
  const word = (a) => a.reduce((acc, b, i) => acc | (b << i), 0);
  assert.equal(word(f1), word(f2), 'both format copies agree');
  const valid = new Map();
  for (let d = 0; d < 32; d++) { let r = d; for (let i = 0; i < 10; i++) r = (r << 1) ^ ((r >>> 9) * 0x537); valid.set(((d << 10) | r) ^ 0x5412, d); }
  assert.ok(valid.has(word(f1)), 'format bits are a valid BCH codeword');
  const fd = valid.get(word(f1)); assert.equal(fd >> 3, 0, 'level M'); const mask = fd & 7;
  // Which modules carry data: everything but finders+separators+format, timing, alignment, version info, dark module.
  const fn = Array.from({ length: size }, () => new Array(size).fill(false));
  for (let y = 0; y < 9; y++) for (let x = 0; x < 9; x++) fn[y][x] = true;
  for (let y = 0; y < 9; y++) for (let x = size - 8; x < size; x++) fn[y][x] = true;
  for (let y = size - 8; y < size; y++) for (let x = 0; x < 9; x++) fn[y][x] = true;
  for (let i = 0; i < size; i++) { fn[6][i] = true; fn[i][6] = true; }
  if (version >= 2) {
    const n = Math.floor(version / 7) + 2; const step = Math.ceil((version * 4 + 4) / (n * 2 - 2)) * 2; const pos = [6];
    for (let p = size - 7; pos.length < n; p -= step) pos.splice(1, 0, p);
    pos.forEach((cy, i) => pos.forEach((cx, j) => { if ((i === 0 && j === 0) || (i === 0 && j === n - 1) || (i === n - 1 && j === 0)) return; for (let dy = -2; dy <= 2; dy++) for (let dx = -2; dx <= 2; dx++) fn[cy + dy][cx + dx] = true; }));
  }
  if (version >= 7) for (let a = 0; a < 6; a++) for (let b = size - 11; b < size - 8; b++) { fn[a][b] = true; fn[b][a] = true; }
  const inv = [(x, y) => (x + y) % 2 === 0, (x, y) => y % 2 === 0, (x) => x % 3 === 0, (x, y) => (x + y) % 3 === 0, (x, y) => (Math.floor(x / 3) + Math.floor(y / 2)) % 2 === 0, (x, y) => ((x * y) % 2) + ((x * y) % 3) === 0, (x, y) => (((x * y) % 2) + ((x * y) % 3)) % 2 === 0, (x, y) => (((x + y) % 2) + ((x * y) % 3)) % 2 === 0][mask];
  const stream = [];
  let up = true;
  for (let col = size - 1; col >= 1; col -= 2) {
    if (col === 6) col = 5;
    for (let k = 0; k < size; k++) { const y = up ? size - 1 - k : k; for (const x of [col, col - 1]) if (!fn[y][x]) stream.push(bits(y, x) ^ (inv(x, y) ? 1 : 0)); }
    up = !up;
  }
  const raw = []; for (let i = 0; i + 8 <= stream.length; i += 8) raw.push(stream.slice(i, i + 8).reduce((a, b) => (a << 1) | b, 0));
  const ECC = [0, 10, 16, 26, 18, 24, 16, 18, 22, 22, 26][version]; const NB = [0, 1, 1, 1, 2, 2, 4, 4, 4, 5, 5][version];
  const short = NB - (raw.length % NB); const shortLen = Math.floor(raw.length / NB);
  const blocks = Array.from({ length: NB }, (_, i) => []);
  let at = 0;
  for (let c = 0; c < shortLen - ECC + 1; c++) for (let b = 0; b < NB; b++) { if (c === shortLen - ECC && b < short) continue; blocks[b].push(raw[at++]); }
  for (let c = 0; c < ECC; c++) for (let b = 0; b < NB; b++) blocks[b].push(raw[at++]);
  // Reed-Solomon check: every block is a multiple of the generator (all syndromes zero).
  const exp = new Array(512); const log = new Array(256); let v = 1; for (let i = 0; i < 255; i++) { exp[i] = v; log[v] = i; v <<= 1; if (v & 256) v ^= 0x11d; } for (let i = 255; i < 512; i++) exp[i] = exp[i - 255];
  const mul = (a, b) => (a && b ? exp[log[a] + log[b]] : 0);
  for (const blk of blocks) for (let s = 0; s < ECC; s++) { let acc = 0; for (const c of blk) acc = mul(acc, exp[s]) ^ c; assert.equal(acc, 0, `syndrome ${s} of a block`); }
  const data = []; blocks.forEach((blk) => data.push(...blk.slice(0, blk.length - ECC)));
  const bitsOut = data.flatMap((b) => Array.from({ length: 8 }, (_, i) => (b >> (7 - i)) & 1));
  const take = (n) => bitsOut.splice(0, n).reduce((a, b) => (a << 1) | b, 0);
  assert.equal(take(4), 0b0100, 'byte mode');
  const len = take(version <= 9 ? 8 : 16);
  return Buffer.from(Array.from({ length: len }, () => take(8))).toString('utf8');
}

test('the QR encoder: Reed-Solomon known answer, and its pictures read back as the text, at every size the setup link can need', async () => {
  const qr = await server.ssrLoadModule('/src/v2/lib/qr.ts');
  // "HELLO WORLD" at 1-M: 16 data codewords, 10 error-correction codewords (the worked example in the QR tutorials).
  assert.deepEqual(qr.reedSolomonRemainder([32, 91, 11, 120, 209, 114, 220, 77, 67, 64, 236, 17, 236, 17, 236, 17], 10), [196, 35, 39, 119, 235, 215, 231, 226, 93, 23]);
  const texts = [
    'A',
    'otpauth://totp/Noevia:sam?secret=JBSWY3DPEHPK3PXP',
    URI,
    `otpauth://totp/Noevia:${'x'.repeat(40)}?secret=${'A'.repeat(32)}&issuer=Noevia&algorithm=SHA1&digits=6&period=30`,
    'ünïcödé ✓ ' + 'z'.repeat(150),
    'q'.repeat(210),
  ];
  const sizes = new Set();
  for (const text of texts) {
    const m = qr.encodeQr(text);
    sizes.add(m.length);
    assert.equal((m.length - 17) % 4, 0);
    // Finder patterns in three corners: a dark ring, a light ring, a dark 3x3.
    for (const [oy, ox] of [[0, 0], [0, m.length - 7], [m.length - 7, 0]]) {
      for (let i = 0; i < 7; i++) for (let j = 0; j < 7; j++) {
        const ring = Math.max(Math.abs(i - 3), Math.abs(j - 3));
        assert.equal(m[oy + i][ox + j], ring !== 2, `finder at ${oy},${ox}`);
      }
    }
    for (let i = 8; i < m.length - 8; i++) assert.equal(m[6][i], i % 2 === 0, 'timing row');
    assert.equal(decodeQr(m), text, `read back ${text.slice(0, 30)}…`);
  }
  assert.ok(sizes.size >= 4, `several versions exercised: ${[...sizes]}`);
  assert.throws(() => qr.encodeQr('x'.repeat(300)), /capacity/);
});
