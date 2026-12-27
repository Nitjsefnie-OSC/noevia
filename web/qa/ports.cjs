// Ports for the browser scripts in this folder, so any number of them can run at the same time, from one checkout or several.
//   const PORT = takePort();        a port nobody else uses, for as long as this script runs; every call gives another one
//
// Asking the system for "any free port" and then closing it again isn't enough: a script starts and stops its stub server many times on
// the same port, and in between somebody else can get it. So a script takes a whole block. The block's first port is held open until the
// script ends, however it ends, and whoever finds it taken goes on to the next block. The blocks lie below the ports the system hands
// out to outgoing connections (a browser opens hundreds).
// QA_PORT=<n> starts at n instead: the runner passes the block it holds for a script this way. Set by hand, nothing holds that block: only for a script
// that runs by itself.
'use strict';
const net = require('node:net');
const { spawnSync } = require('node:child_process');

const FIRST = 25000, BLOCK = 40, BLOCKS = 160; // 25000 to 31399

/** Binds at once (listen() without a host does), so a script can have its port on its first line. Null when somebody has it. */
function bind(port) {
  const s = net.createServer((c) => c.destroy());
  s.on('error', () => {});
  s.listen({ port, exclusive: true });
  if (!s.address()) return null;
  s.unref();
  return s;
}
/**
 * Free for everybody and also on this machine's own addresses, where the stubs listen and the browser looks: a Mac lets the first succeed while somebody
 * holds the port on 127.0.0.1. Listening on one address can't be done at once here, so a small process of its own tries (a machine without ::1 is fine).
 */
const TRY = `const net = require('node:net'); for (const host of ['127.0.0.1', '::1']) net.createServer().on('error', (e) => { if (e.code !== 'EADDRNOTAVAIL' && e.code !== 'EAFNOSUPPORT') process.exit(3); }).listen({ port: Number(process.argv[1]), host }, function () { this.close(); });`;
function isFree(port) {
  const s = bind(port);
  if (!s) return false;
  s.close();
  const { status, error } = spawnSync(process.execPath, ['-e', TRY, String(port)], { stdio: 'ignore', env: { ...process.env, NODE_OPTIONS: '' } });
  if (status !== 0 && status !== 3) throw error || new Error(`could not look whether port ${port} is free (exit ${status})`);
  return status === 0;
}

/** A block of ports of one's own: { first, last, release }. */
function takeBlock() {
  const start = Math.floor(Math.random() * BLOCKS);
  for (let i = 0; i < BLOCKS; i++) {
    const held = FIRST + ((start + i) % BLOCKS) * BLOCK;
    const guard = bind(held);
    if (guard) return { first: held + 1, last: held + BLOCK - 1, release: () => guard.close() };
  }
  throw new Error(`no free block of ports between ${FIRST} and ${FIRST + BLOCKS * BLOCK - 1}`);
}

let next = 0, last = -1;
function takePort() {
  if (!next && Number(process.env.QA_PORT)) { next = Number(process.env.QA_PORT); last = next + BLOCK - 2; }
  for (;;) {
    if (next > last) ({ first: next, last } = takeBlock());
    const port = next++;
    if (isFree(port)) return port;
  }
}

module.exports = { takePort, takeBlock };
