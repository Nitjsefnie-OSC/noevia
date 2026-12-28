'use strict';
// Pure-CPU hybrid lexical scoring (Okapi BM25 + exact-identifier / exact-phrase / filename boosts)
// and deterministic Reciprocal Rank Fusion (RRF) for project search.
//
// Strictly gated behind RAG_HYBRID_LEXICAL (off by default).
// Mirrors rs/crates/project-retrieval/src/hybrid.rs 1:1 so Node rag.cjs and Rust native retrieval
// produce identical rankings and scores.

const HYBRID_LEXICAL_ENV = 'RAG_HYBRID_LEXICAL';

const MAX_QUERY_CHARS = 2000;
const MAX_RAW_QUERY_TOKENS = 256;
const MAX_QUERY_TOKENS = 64;
const MAX_TOKEN_CHARS = 64;
const MAX_DOC_CHARS = 16384;
const MAX_DOC_TOKENS = 4096;
const MAX_LEXICAL_SCAN_ROWS = 4000;
const MAX_LEXICAL_SCAN_BYTES = 8 * 1024 * 1024;

const BM25_K1 = 1.5;
const BM25_B = 0.75;
const RRF_K = 60.0;
const RRF_W_VEC = 1.0;
const RRF_W_LEX = 0.80;
const RRF_W_MULTI = 0.20;
const RRF_W_IDENT = 0.45;

const STOPWORDS = new Set([
  'a', 'about', 'after', 'again', 'all', 'already', 'also', 'always', 'an', 'and', 'any', 'are',
  'as', 'at', 'be', 'been', 'before', 'being', 'between', 'both', 'by', 'can', 'could', 'do',
  'does', 'during', 'each', 'ever', 'few', 'for', 'from', 'had', 'has', 'have', 'here', 'how',
  'in', 'into', 'is', 'it', 'its', 'just', 'many', 'may', 'might', 'more', 'most', 'much',
  'must', 'never', 'not', 'of', 'off', 'on', 'only', 'or', 'other', 'out', 'over', 'same',
  'should', 'some', 'still', 'such', 'than', 'that', 'the', 'their', 'them', 'then', 'there',
  'these', 'they', 'this', 'those', 'through', 'to', 'under', 'very', 'was', 'were', 'what',
  'when', 'where', 'which', 'while', 'who', 'why', 'will', 'with', 'within', 'without', 'would',
]);

// Match Rust char::is_alphanumeric() (Alphabetic | Number) and char::is_whitespace() (White_Space).
const ALNUM_CHAR_RE = /^[\p{Alphabetic}\p{N}]$/u;
const WS_CHAR_RE = /^\p{White_Space}$/u;
const SLOT_TABLE_RE = /^(vec_items|vec_[0-9a-f]{16})$/;
const SLOT_MAP_RE = /^vecmap_[0-9a-f]{16}$/;

/** Strictly off by default; only "1", "true", "yes", or "on" (trimmed, case-insensitive) enable it. */
function isHybridEnabled(value) {
  const t = String(value ?? '').trim().toLowerCase();
  return t === '1' || t === 'true' || t === 'yes' || t === 'on';
}

function isConnector(ch) {
  return ch === '_' || ch === '-' || ch === '.';
}

function isAlnum(ch) {
  return ALNUM_CHAR_RE.test(ch);
}

/** Whether a token looks like an exact identifier / code / SKU / version / numeric token. */
function isIdentifierToken(token) {
  for (const ch of String(token || '')) {
    if (isConnector(ch) || (ch >= '0' && ch <= '9')) return true;
  }
  return false;
}

function trimConnectors(s) {
  let start = 0;
  let end = s.length;
  while (start < end && isConnector(s[start])) start += 1;
  while (end > start && isConnector(s[end - 1])) end -= 1;
  return s.slice(start, end);
}

function takeChars(s, max) {
  let out = '';
  let n = 0;
  for (const ch of s) {
    if (n >= max) break;
    out += ch;
    n += 1;
  }
  return out;
}

function charCount(s) {
  let n = 0;
  for (const _ of s) n += 1;
  return n;
}

function hasAlnum(s) {
  for (const ch of s) {
    if (isAlnum(ch)) return true;
  }
  return false;
}

function hasConnector(s) {
  for (let i = 0; i < s.length; i += 1) {
    if (isConnector(s[i])) return true;
  }
  return false;
}

function pushSpan(span, out, maxTokens) {
  if (out.length >= maxTokens) return;
  const trimmed = trimConnectors(span);
  if (!trimmed) return;
  const loweredRaw = takeChars(trimmed.toLowerCase(), MAX_TOKEN_CHARS);
  const lowered = trimConnectors(loweredRaw);
  if (!lowered) return;
  if (!hasConnector(lowered)) {
    if (charCount(lowered) >= 2 && !STOPWORDS.has(lowered)) out.push(lowered);
    return;
  }
  if (charCount(lowered) >= 2 && hasAlnum(lowered) && !STOPWORDS.has(lowered)) {
    out.push(lowered);
  }
  let partStart = 0;
  for (let i = 0; i <= lowered.length; i += 1) {
    if (out.length >= maxTokens) break;
    if (i === lowered.length || isConnector(lowered[i])) {
      const part = lowered.slice(partStart, i);
      if (charCount(part) >= 2 && !STOPWORDS.has(part)) out.push(part);
      partStart = i + 1;
    }
  }
}

/** Linear-time, ReDoS-free tokenizer preserving compound code/ID tokens and sub-parts. */
function tokenizeWithLimit(text, maxChars, maxTokens) {
  const out = [];
  let cur = '';
  let seenChars = 0;
  for (const ch of String(text ?? '')) {
    if (seenChars >= maxChars) break;
    seenChars += 1;
    if (isAlnum(ch) || isConnector(ch)) {
      cur += ch;
    } else if (cur) {
      pushSpan(cur, out, maxTokens);
      cur = '';
      if (out.length >= maxTokens) break;
    }
  }
  if (cur && out.length < maxTokens) pushSpan(cur, out, maxTokens);
  return out;
}

function tokenize(text) {
  return tokenizeWithLimit(text, MAX_DOC_CHARS, MAX_DOC_TOKENS);
}

function stemOf(file) {
  const s = String(file ?? '');
  const lastSlash = Math.max(s.lastIndexOf('/'), s.lastIndexOf('\\'));
  const baseStart = lastSlash >= 0 ? lastSlash + 1 : 0;
  const base = s.slice(baseStart);
  const dotRel = base.lastIndexOf('.');
  if (dotRel <= 0) return null;
  const ext = base.slice(dotRel + 1);
  if (ext.length < 1 || ext.length > 10) return null;
  let allDigit = true;
  for (let i = 0; i < ext.length; i += 1) {
    const code = ext.charCodeAt(i);
    const isDigit = code >= 48 && code <= 57;
    const isAlpha = (code >= 65 && code <= 90) || (code >= 97 && code <= 122);
    if (!isDigit && !isAlpha) return null;
    if (!isDigit) allDigit = false;
  }
  if (allDigit) return null;
  return s.slice(0, baseStart + dotRel);
}

function tokenizeFilename(file) {
  const set = new Set(tokenizeWithLimit(file, 512, 128));
  const stem = stemOf(file);
  if (stem) {
    for (const tok of tokenizeWithLimit(stem, 512, 128)) set.add(tok);
  }
  return set;
}

function queryTerms(query) {
  const raw = tokenizeWithLimit(query, MAX_QUERY_CHARS, MAX_RAW_QUERY_TOKENS);
  const seen = new Set();
  const unique = [];
  for (const tok of raw) {
    if (!seen.has(tok)) {
      seen.add(tok);
      unique.push(tok);
      if (unique.length >= MAX_QUERY_TOKENS) break;
    }
  }
  return unique;
}

function normalizeWsLower(text, maxChars) {
  let out = '';
  let prevWs = true;
  let seen = 0;
  for (const ch of String(text ?? '')) {
    if (seen >= maxChars) break;
    seen += 1;
    if (WS_CHAR_RE.test(ch)) {
      if (!prevWs) {
        out += ' ';
        prevWs = true;
      }
    } else {
      out += ch.toLowerCase();
      prevWs = false;
    }
  }
  if (out.endsWith(' ')) out = out.slice(0, -1);
  return out;
}

function prevCodePointChar(str, idx) {
  if (idx <= 0) return null;
  const low = str.charCodeAt(idx - 1);
  if (low >= 0xdc00 && low <= 0xdfff && idx >= 2) {
    const high = str.charCodeAt(idx - 2);
    if (high >= 0xd800 && high <= 0xdbff) return str.slice(idx - 2, idx);
  }
  return str[idx - 1];
}

function nextCodePointChar(str, idx) {
  if (idx >= str.length) return null;
  const high = str.charCodeAt(idx);
  if (high >= 0xd800 && high <= 0xdbff && idx + 1 < str.length) {
    const low = str.charCodeAt(idx + 1);
    if (low >= 0xdc00 && low <= 0xdfff) return str.slice(idx, idx + 2);
  }
  return str[idx];
}

function containsWholePhrase(haystack, needle) {
  if (!needle) return false;
  let offset = 0;
  while (offset <= haystack.length) {
    const start = haystack.indexOf(needle, offset);
    if (start < 0) return false;
    const end = start + needle.length;
    const before = prevCodePointChar(haystack, start);
    const after = nextCodePointChar(haystack, end);
    const beforeOk = before === null || !isAlnum(before);
    const afterOk = after === null || !isAlnum(after);
    if (beforeOk && afterOk) return true;
    const first = nextCodePointChar(haystack, start);
    offset = start + (first ? first.length : 1);
  }
  return false;
}

/**
 * Score live current-version chunks with Okapi BM25 + exact-identifier + exact-phrase + filename
 * boosts. Returns at most `limit` chunks strictly having score > 0, ordered by score DESC, id ASC.
 */
function scoreLexical(query, docs, limit) {
  if (!Array.isArray(docs) || docs.length === 0 || !(limit > 0)) return [];
  const qTerms = queryTerms(query);
  if (qTerms.length === 0) return [];
  const qTermSet = new Set(qTerms);
  const qIdentSet = new Set(qTerms.filter(isIdentifierToken));
  const qPhrase = normalizeWsLower(query, MAX_QUERY_CHARS);
  const phraseActive = qTerms.length >= 2 && qPhrase.includes(' ') && charCount(qPhrase) >= 4;

  const docStats = new Array(docs.length);
  let totalDl = 0;
  const df = new Map();

  for (let i = 0; i < docs.length; i += 1) {
    const doc = docs[i];
    const bodyTokens = tokenizeWithLimit(doc.body, MAX_DOC_CHARS, MAX_DOC_TOKENS);
    const dl = bodyTokens.length;
    totalDl += dl;
    const tfBody = new Map();
    for (const tok of bodyTokens) {
      if (qTermSet.has(tok)) tfBody.set(tok, (tfBody.get(tok) || 0) + 1);
    }
    const fileHits = new Set();
    for (const tok of tokenizeFilename(doc.file)) {
      if (qTermSet.has(tok)) fileHits.add(tok);
    }
    for (const qt of qTerms) {
      if (tfBody.has(qt) || fileHits.has(qt)) df.set(qt, (df.get(qt) || 0) + 1);
    }
    docStats[i] = { dl, tfBody, fileHits };
  }

  const n = docs.length;
  const avgDl = Math.max(totalDl / n, 1.0);
  const idfByTerm = qTerms.map((qt) => {
    const docFreq = df.get(qt) || 0;
    return Math.log((n - docFreq + 0.5) / (docFreq + 0.5) + 1.0);
  });

  const scored = [];
  for (let i = 0; i < docs.length; i += 1) {
    const doc = docs[i];
    const { dl, tfBody, fileHits } = docStats[i];
    if (tfBody.size === 0 && fileHits.size === 0) continue;

    const denomBase = BM25_K1 * (1.0 - BM25_B + BM25_B * (dl / avgDl));
    let bm25Body = 0.0;
    let fileBoost = 0.0;
    let identBoost = 0.0;
    let exactIdent = false;
    let matchedTerms = 0;

    for (let j = 0; j < qTerms.length; j += 1) {
      const qt = qTerms[j];
      const idf = idfByTerm[j];
      const tf = tfBody.get(qt) || 0;
      const inFile = fileHits.has(qt);
      const isIdent = qIdentSet.has(qt);
      if (tf > 0 || inFile) matchedTerms += 1;
      if (tf > 0) bm25Body += idf * ((tf * (BM25_K1 + 1.0)) / (tf + denomBase));
      if (inFile) fileBoost += idf * (isIdent ? 1.5 : 0.8);
      if (isIdent && (tf > 0 || inFile)) {
        identBoost += 2.0 * idf;
        exactIdent = true;
      }
    }

    const exactPhrase = phraseActive && containsWholePhrase(normalizeWsLower(doc.body, MAX_DOC_CHARS), qPhrase);
    const phraseBoost = exactPhrase ? 2.0 : 0.0;
    const total = bm25Body + fileBoost + identBoost + phraseBoost;
    if (Number.isFinite(total) && total > 0) {
      scored.push({
        id: doc.id,
        file: doc.file,
        body: doc.body,
        score: total,
        exactIdent: exactIdent || exactPhrase,
        multiTerm: matchedTerms >= 2,
      });
    }
  }

  scored.sort((a, b) => (b.score !== a.score ? b.score - a.score : a.id - b.id));
  return scored.slice(0, limit);
}

/**
 * Deterministic Reciprocal Rank Fusion (k = 60) over dense vector hits and lexical BM25 hits.
 * Returns up to `pool` hits with scores normalized into (0.0, 1.0] and rounded to 3 decimals.
 */
function fuseRrf(dense, lexical, pool) {
  if (!(pool > 0) || ((!dense || dense.length === 0) && (!lexical || lexical.length === 0))) return [];
  const entries = new Map();
  const MAX_RANK = Number.MAX_SAFE_INTEGER;

  for (let i = 0; i < (dense ? dense.length : 0); i += 1) {
    const h = dense[i];
    const rank = i + 1;
    const contrib = RRF_W_VEC / (RRF_K + rank);
    const existing = entries.get(h.id);
    if (existing) {
      if (existing.vecRank === MAX_RANK) {
        existing.vecRank = rank;
        existing.rrfRaw += contrib;
      }
    } else {
      entries.set(h.id, {
        id: h.id,
        file: h.file,
        body: h.body,
        rrfRaw: contrib,
        exactIdent: false,
        vecRank: rank,
        lexRank: MAX_RANK,
      });
    }
  }

  for (let i = 0; i < (lexical ? lexical.length : 0); i += 1) {
    const h = lexical[i];
    const rank = i + 1;
    const lexWeight = h.exactIdent
      ? RRF_W_LEX + RRF_W_IDENT
      : (h.multiTerm ? RRF_W_LEX + RRF_W_MULTI : RRF_W_LEX);
    const contrib = lexWeight / (RRF_K + rank);
    const existing = entries.get(h.id);
    if (existing) {
      if (existing.lexRank === MAX_RANK) {
        existing.lexRank = rank;
        existing.rrfRaw += contrib;
        existing.exactIdent = existing.exactIdent || Boolean(h.exactIdent);
      }
    } else {
      entries.set(h.id, {
        id: h.id,
        file: h.file,
        body: h.body,
        rrfRaw: contrib,
        exactIdent: Boolean(h.exactIdent),
        vecRank: MAX_RANK,
        lexRank: rank,
      });
    }
  }

  const ranked = Array.from(entries.values());
  ranked.sort((a, b) => {
    if (b.rrfRaw !== a.rrfRaw) return b.rrfRaw - a.rrfRaw;
    if (a.exactIdent !== b.exactIdent) return a.exactIdent ? -1 : 1;
    if (a.vecRank !== b.vecRank) return a.vecRank - b.vecRank;
    if (a.lexRank !== b.lexRank) return a.lexRank - b.lexRank;
    return a.id - b.id;
  });

  const rrfMax = (RRF_W_VEC + RRF_W_LEX + RRF_W_IDENT) / (RRF_K + 1.0);
  return ranked.slice(0, pool).map((e) => {
    const norm = Math.min(1.0, Math.max(0.0, e.rrfRaw / rrfMax));
    return {
      file: e.file,
      body: e.body,
      score: Math.round(norm * 1000) / 1000,
    };
  });
}

/**
 * Bounded, read-only scan of live current-version text chunks belonging to the active slot.
 * Mirrors project-retrieval/src/search.rs `lexical_scan_docs`.
 */
function scanLexicalDocs(db, slot, versionsJson, isCurrentFn) {
  if (!slot || typeof slot.table !== 'string' || !SLOT_TABLE_RE.test(slot.table)) return [];
  if (slot.map != null && (typeof slot.map !== 'string' || !SLOT_MAP_RE.test(slot.map))) return [];
  const cols = new Set(db.prepare('PRAGMA table_info(chunks)').all().map((c) => c.name));
  const versionCol = cols.has('version') ? 'c.version' : 'NULL';
  const kindCol = cols.has('kind') ? 'c.kind' : 'NULL';
  const directCol = cols.has('direct') ? 'c.direct' : 'NULL';
  const currentSql = ` AND NOT EXISTS (SELECT 1 FROM json_each(?) w WHERE w.key = c.file AND (w.type = 'null' OR w.value IS NOT ${versionCol}))`;
  const sql = slot.map
    ? `SELECT c.id, c.file, c.body, ${versionCol} AS version
       FROM chunks c
       JOIN ${slot.map} m ON m.chunk_id = c.id AND m.content_hash = c.content_hash
       WHERE COALESCE(${kindCol}, 'text') = 'text' AND COALESCE(${directCol}, 0) = 0${currentSql}
       ORDER BY c.id DESC
       LIMIT ?`
    : `SELECT c.id, c.file, c.body, ${versionCol} AS version
       FROM chunks c
       WHERE COALESCE(${kindCol}, 'text') = 'text' AND COALESCE(${directCol}, 0) = 0
         AND c.id IN (SELECT chunk_id FROM ${slot.table})${currentSql}
       ORDER BY c.id DESC
       LIMIT ?`;

  const out = [];
  let scannedBytes = 0;
  for (const row of db.prepare(sql).iterate(versionsJson, MAX_LEXICAL_SCAN_ROWS)) {
    if (isCurrentFn && !isCurrentFn(row.file, row.version)) continue;
    const body = String(row.body ?? '');
    const nextBytes = scannedBytes + Buffer.byteLength(body, 'utf8');
    if (nextBytes > MAX_LEXICAL_SCAN_BYTES) continue;
    scannedBytes = nextBytes;
    out.push({ id: row.id, file: row.file, body });
  }
  return out;
}

module.exports = {
  HYBRID_LEXICAL_ENV,
  MAX_QUERY_CHARS,
  MAX_RAW_QUERY_TOKENS,
  MAX_QUERY_TOKENS,
  MAX_TOKEN_CHARS,
  MAX_DOC_CHARS,
  MAX_DOC_TOKENS,
  MAX_LEXICAL_SCAN_ROWS,
  MAX_LEXICAL_SCAN_BYTES,
  BM25_K1,
  BM25_B,
  RRF_K,
  RRF_W_VEC,
  RRF_W_LEX,
  RRF_W_MULTI,
  RRF_W_IDENT,
  isHybridEnabled,
  isIdentifierToken,
  tokenize,
  tokenizeWithLimit,
  tokenizeFilename,
  queryTerms,
  scoreLexical,
  fuseRrf,
  scanLexicalDocs,
};
