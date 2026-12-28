#!/usr/bin/env node
// Local sign-in proxy for live QA of UI v2 with the dedicated QA account (never the owner's).
//   node qa/live-proxy.cjs [port]    → http://127.0.0.1:<port>/ui-v2.html
// It reads the QA member's credentials from the overseer's 0600 env file on MODELHOST over ssh, signs in once
// against the live site, keeps the session cookie in memory, and forwards every browser request with it.
// The password lives only in this process: it is never printed, logged or written to disk, so a browser
// can drive the live site as the QA account without the password ever being typed or sent through a tool.
// LIVE_QA_ROLE=admin uses qa-admin instead (default: member). LIVE_ORIGIN overrides the site.
// LOCAL_V2=1 serves /ui-v2.html and /v2-assets/* from this checkout's dist (npm run build) while every /api call goes to
// the live site: it tests an unreleased v2 build against the real backend as the QA account, deploying nothing.
'use strict';
const http = require('node:http');
const https = require('node:https');
const { execFileSync } = require('node:child_process');

const PORT = Number(process.argv[2] || 31530);
const ORIGIN = new URL(process.env.LIVE_ORIGIN || 'https://noevia.example.com');
const ROLE = (process.env.LIVE_QA_ROLE || 'member').toUpperCase() === 'ADMIN' ? 'ADMIN' : 'MEMBER';
const ENV_FILE = '~/noevia-work/handoff/security/qa-live-accounts.env';

const fs = require('node:fs');
const path = require('node:path');
const DIST = path.join(__dirname, '..', 'dist');
const LOCAL_V2 = process.env.LOCAL_V2 === '1';
const MIME = { '.html': 'text/html; charset=utf-8', '.js': 'text/javascript', '.css': 'text/css', '.svg': 'image/svg+xml', '.woff2': 'font/woff2', '.png': 'image/png' };

const jar = new Map(); // cookie name -> value
const remember = (setCookie) => {
  for (const line of setCookie || []) {
    const [pair] = line.split(';');
    const i = pair.indexOf('=');
    if (i > 0) { const name = pair.slice(0, i).trim(); const value = pair.slice(i + 1).trim(); if (/max-age=0|expires=thu, 01 jan 1970/i.test(line) || value === '') jar.delete(name); else jar.set(name, value); }
  }
};
/** The token the server compares, under its new or its old name. */
const csrfToken = () => jar.get('__Host-noevia_csrf') || jar.get('cowork_csrf') || '';
const cookieHeader = () => [...jar].map(([k, v]) => `${k}=${v}`).join('; ');

function qaEnvHost() {
  const h = process.env.QA_ENV_HOST;
  if (!h) { console.error('live-proxy: set QA_ENV_HOST to the ssh host that holds the QA accounts file'); process.exit(2); }
  return h;
}

function credentials() {
  const out = execFileSync('ssh', ['-o', 'ConnectTimeout=10', qaEnvHost(), `grep -E '^QA_${ROLE}_(USER|PASSWORD)=' ${ENV_FILE}`], { encoding: 'utf8' });
  const get = (k) => { const m = new RegExp(`^QA_${ROLE}_${k}=(.*)$`, 'm').exec(out); return m ? m[1].replace(/^['"]|['"]$/g, '') : ''; };
  const username = get('USER'), password = get('PASSWORD');
  if (!username.startsWith('qa-') || !password) throw new Error('QA credentials not found (the user name must start with qa-)');
  return { username, password };
}

function upstream(method, path, headers, body, onResponse) {
  const req = https.request({ host: ORIGIN.hostname, port: ORIGIN.port || 443, method, path, headers: { ...headers, host: ORIGIN.host } }, onResponse);
  req.on('error', (e) => onResponse(Object.assign(new (require('node:stream').Readable)({ read() { this.push(null); } }), { statusCode: 502, headers: {}, error: e })));
  if (body) req.write(body);
  req.end();
}

function signIn() {
  const { username, password } = credentials();
  const payload = JSON.stringify({ username, password });
  return new Promise((resolve, reject) => {
    upstream('POST', '/api/auth/login/password', { 'content-type': 'application/json', 'content-length': Buffer.byteLength(payload), origin: ORIGIN.origin }, payload, (res) => {
      remember(res.headers['set-cookie']);
      let raw = '';
      res.on('data', (c) => { raw += c; });
      res.on('end', () => {
        if (res.statusCode !== 200) return reject(new Error(`sign-in failed (${res.statusCode})`));
        try { resolve(JSON.parse(raw).user); } catch { reject(new Error('sign-in answered with something unexpected')); }
      });
    });
  });
}

// Sign the QA session out again when the proxy stops, so it leaves no extra device behind.
const signOut = () => new Promise((resolve) => {
  const csrf = csrfToken();
  upstream('POST', '/api/auth/logout', { cookie: cookieHeader(), origin: ORIGIN.origin, 'content-type': 'application/json', 'content-length': 2, ...(csrf ? { 'x-csrf-token': csrf } : {}) }, '{}', (res) => { res.resume(); res.on('end', resolve); });
  setTimeout(resolve, 5000);
});
for (const sig of ['SIGINT', 'SIGTERM']) process.on(sig, () => { signOut().then(() => process.exit(0)); });

(async () => {
  const user = await signIn();
  console.log(`signed in as ${user.username} (${user.role}); proxy on http://127.0.0.1:${PORT}/ui-v2.html`);
  http.createServer((req, res) => {
    const chunks = [];
    req.on('data', (c) => chunks.push(c));
    req.on('end', () => {
      const body = Buffer.concat(chunks);
      if (LOCAL_V2 && req.method === 'GET' && (req.url.split('?')[0] === '/ui-v2.html' || req.url.startsWith('/v2-assets/'))) {
        const file = path.join(DIST, req.url.split('?')[0].replace(/^\/ui-v2\.html$/, '/ui-v2.html'));
        if (!file.startsWith(DIST) || !fs.existsSync(file) || fs.statSync(file).isDirectory()) { res.writeHead(404); return res.end(); }
        res.writeHead(200, { 'content-type': MIME[path.extname(file)] || 'application/octet-stream' });
        return fs.createReadStream(file).pipe(res);
      }
      const headers = { ...req.headers };
      delete headers['accept-encoding'];
      headers.cookie = cookieHeader();
      if (headers.origin) headers.origin = ORIGIN.origin;
      // Once the server has given up the old names the page finds no token here (see below), so this proxy adds the one it keeps.
      if (!['GET', 'HEAD', 'OPTIONS'].includes(req.method) && !headers['x-csrf-token'] && csrfToken()) headers['x-csrf-token'] = csrfToken();
      if (headers.referer) headers.referer = headers.referer.replace(/^http:\/\/[^/]+/, ORIGIN.origin);
      upstream(req.method, req.url, headers, body.length ? body : null, (up) => {
        remember(up.headers['set-cookie']);
        if (up.statusCode === 502 && up.error) { res.writeHead(502); return res.end('upstream unreachable'); }
        const out = { ...up.headers };
        delete out['set-cookie'];
        // The client reads the CSRF cookie in JS; the session cookie stays inside this proxy.
        // A browser takes no __Host- cookie over plain http, so the page gets the token under the old name, whichever name the server used.
        if (csrfToken()) out['set-cookie'] = [`cowork_csrf=${csrfToken()}; Path=/; SameSite=Lax`];
        res.writeHead(up.statusCode, out);
        up.pipe(res);
      });
    });
  }).listen(PORT, '127.0.0.1');
})().catch((e) => { console.error(e.message); process.exit(1); });
