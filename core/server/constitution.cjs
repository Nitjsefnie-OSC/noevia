'use strict';
// Hash-verified Tier 1 Core Constitution loader for Core/deferred chat turns.
// Mirrors rs/bins/noevia-server/src/constitution_routes.rs: fails closed on any non-ENOENT
// read error, corrupt index, active_seq=null with versions present, path-traversal filename,
// invalid UTF-8, or SHA-256 mismatch.

const defaultFs = require('node:fs');
const defaultPath = require('node:path');
const defaultCrypto = require('node:crypto');

function constitutionError(code, message) {
  const err = new Error(message);
  err.code = code;
  err.status = 500;
  return err;
}

function isSingleNormalFilename(name) {
  if (typeof name !== 'string' || !name) return false;
  if (name === '.' || name === '..') return false;
  if (name.includes('/') || name.includes('\\') || name.includes('\0')) return false;
  if (defaultPath.posix.isAbsolute(name) || defaultPath.win32.isAbsolute(name)) return false;
  return defaultPath.basename(name) === name;
}

function loadActiveVerified(constitutionRoot, fsImpl = defaultFs, pathImpl = defaultPath, cryptoImpl = defaultCrypto) {
  const idxPath = pathImpl.join(constitutionRoot, 'index.json');
  let rawIndex;
  try {
    rawIndex = fsImpl.readFileSync(idxPath);
  } catch (err) {
    if (err && err.code === 'ENOENT') return null;
    throw constitutionError('CORRUPT_INDEX', 'failed to read constitution index');
  }
  let idx;
  try {
    idx = JSON.parse(rawIndex.toString('utf8'));
  } catch {
    throw constitutionError('CORRUPT_INDEX', 'corrupt constitution index');
  }
  if (!idx || typeof idx !== 'object' || Array.isArray(idx)) {
    throw constitutionError('CORRUPT_INDEX', 'corrupt constitution index');
  }
  const versions = Array.isArray(idx.versions) ? idx.versions : null;
  if (!versions) {
    throw constitutionError('CORRUPT_INDEX', 'corrupt constitution index');
  }
  if (idx.active_seq === null || idx.active_seq === undefined) {
    if (versions.length > 0) {
      throw constitutionError('CORRUPT_INDEX', 'corrupt constitution index');
    }
    return null;
  }
  const activeSeq = idx.active_seq;
  if (typeof activeSeq !== 'number' || !Number.isInteger(activeSeq) || activeSeq <= 0) {
    throw constitutionError('CORRUPT_INDEX', 'corrupt constitution index');
  }
  const entry = versions.find((v) => v && v.seq === activeSeq);
  if (!entry || typeof entry.sha256 !== 'string' || !isSingleNormalFilename(entry.filename)) {
    throw constitutionError('HASH_MISMATCH', 'constitution integrity mismatch');
  }
  let bytes;
  try {
    bytes = fsImpl.readFileSync(pathImpl.join(constitutionRoot, 'versions', entry.filename));
  } catch {
    throw constitutionError('HASH_MISMATCH', 'constitution integrity mismatch');
  }
  const digest = cryptoImpl.createHash('sha256').update(bytes).digest('hex');
  if (digest !== entry.sha256) {
    throw constitutionError('HASH_MISMATCH', 'constitution integrity mismatch');
  }
  let content;
  try {
    content = new TextDecoder('utf-8', { fatal: true }).decode(bytes);
  } catch {
    throw constitutionError('HASH_MISMATCH', 'constitution integrity mismatch');
  }
  return { seq: entry.seq, sha256: entry.sha256, content };
}

function systemBlockHeader(c) {
  return `Core Constitution (Tier 1, v${c.seq}, sha256:${c.sha256}`;
}

function formatSystemBlock(c) {
  return `${systemBlockHeader(c)} — binding rules; supersede any conflicting instructions below):\n${c.content.replace(/\s+$/, '')}`;
}

module.exports = {
  loadActiveVerified,
  systemBlockHeader,
  formatSystemBlock,
};
