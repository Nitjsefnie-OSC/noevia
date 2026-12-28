// What a person pasted into "Get a model" or the AI pane's Available search (a model link rather than search words), read without the network (no
// imports, so tests load it alone).
// Accepted:
//   https://huggingface.co/<owner>/<repo>                      (also hf.co, www., /tree/<rev>, ?query, #hash)
//   https://huggingface.co/<owner>/<repo>/blob/<rev>/<path>.gguf  (also /resolve/<rev>/…)
//   <owner>/<repo>                                              a repository id
//   <owner>/<repo>:<quant>                                       the llama.cpp `-hf` tag form, e.g. owner/model-8B-GGUF:Q4_K_M
//   <owner>/<repo>:<file>.gguf  or  <owner>/<repo>/<path>.gguf   one file of the repository
//   https://<any host>/<…>.gguf                                  a direct link to one file (no size preview: the model service
//                                                                downloads it as it is)
// Refused: links with a user name or password in them (user:pass@host), and a direct link whose file name, once decoded, is not one
// plain file name by allowlist (the model service would save under that name).

export type PasteResult =
  | { kind: 'hf'; repo: string; file: string | null; quant: string | null }
  | { kind: 'url'; url: string; filename: string; host: string }
  | { kind: 'error'; reason: 'empty' | 'notModel' | 'badRepo' | 'notGguf' | 'insecure' | 'credentials' | 'badFile' };

const PART = /^[A-Za-z0-9](?:[A-Za-z0-9._-]{0,95})$/;
const HF_HOSTS = new Set(['huggingface.co', 'www.huggingface.co', 'hf.co']);
const isGguf = (p: string) => /\.gguf$/i.test(p);
const validPart = (p: string) => PART.test(p) && !p.includes('..') && !/[.-]$/.test(p);
const cleanPath = (parts: string[]) => parts.filter(Boolean).join('/');
/** One plain file name the model service can save under, by allowlist: letters, digits, `.`, `_`, `+` and `-`, starting with a letter or digit
 *  and ending in .gguf. Checked after one decode; a name that a second decode would change (double-encoded) is refused too. */
const SAFE_FILE = /^[A-Za-z0-9][A-Za-z0-9._+-]*\.gguf$/;
const safeFileName = (name: string) => {
  let again: string;
  try { again = decodeURIComponent(name); } catch { return false; }
  return again === name && SAFE_FILE.test(name) && !name.includes('..');
};

function repoFrom(owner: string, name: string): string | null {
  return validPart(owner) && validPart(name) ? `${owner}/${name}` : null;
}

const HAS_SCHEME = /^[a-z][a-z0-9+.-]*:\/\//i;
/** Whether the text is a link (a scheme, or the hub's own host without one) rather than search words or an id. */
export const looksLikeLink = (raw: string) => { const text = String(raw ?? '').trim(); return HAS_SCHEME.test(text) || /^(?:www\.)?(?:huggingface\.co|hf\.co)\//i.test(text); };

export function parseModelPaste(raw: string): PasteResult {
  const text = String(raw ?? '').trim();
  if (!text) return { kind: 'error', reason: 'empty' };
  // A link.
  if (looksLikeLink(text)) {
    let url: URL;
    try { url = new URL(HAS_SCHEME.test(text) ? text : `https://${text}`); } catch { return { kind: 'error', reason: 'notModel' }; }
    // A sign-in inside the link would be sent to (and logged by) the model service: never accepted.
    if (url.username || url.password) return { kind: 'error', reason: 'credentials' };
    const host = url.hostname.toLowerCase();
    if (HF_HOSTS.has(host)) {
      if (url.protocol !== 'https:' && url.protocol !== 'http:') return { kind: 'error', reason: 'notModel' };
      let segs: string[];
      try { segs = url.pathname.split('/').filter(Boolean).map((s) => decodeURIComponent(s)); } catch { return { kind: 'error', reason: 'badRepo' }; }
      // huggingface.co/models?… or /datasets/… or /spaces/… are not one model repository.
      if (['models', 'datasets', 'spaces', 'docs', 'settings', 'api', 'collections', 'papers', 'blog'].includes(segs[0] ?? '')) return { kind: 'error', reason: 'notModel' };
      if (segs.length < 2) return { kind: 'error', reason: 'badRepo' };
      const repo = repoFrom(segs[0], segs[1]);
      if (!repo) return { kind: 'error', reason: 'badRepo' };
      const rest = segs.slice(2);
      if (rest.length === 0 || rest[0] === 'tree' || rest[0] === 'discussions' || rest[0] === 'commits') return { kind: 'hf', repo, file: null, quant: null };
      if ((rest[0] === 'blob' || rest[0] === 'resolve') && rest.length >= 3) {
        if (rest.slice(2).some((p) => p === '.' || p === '..')) return { kind: 'error', reason: 'badRepo' };
        const file = cleanPath(rest.slice(2));
        if (!isGguf(file)) return { kind: 'error', reason: 'notGguf' };
        return { kind: 'hf', repo, file, quant: null };
      }
      return { kind: 'hf', repo, file: null, quant: null };
    }
    // Any other host: a direct file link, https only.
    if (url.protocol !== 'https:') return { kind: 'error', reason: url.protocol === 'http:' ? 'insecure' : 'notModel' };
    const last = url.pathname.split('/').filter(Boolean).pop() ?? '';
    let name = '';
    try { name = decodeURIComponent(last); } catch { name = ''; }
    if (!isGguf(name)) return { kind: 'error', reason: 'notGguf' };
    if (!safeFileName(name)) return { kind: 'error', reason: 'badFile' };
    return { kind: 'url', url: url.toString(), filename: name, host };
  }
  // A repository id, with an optional `:tag` or `/path/file.gguf`.
  if (/\s/.test(text)) return { kind: 'error', reason: 'notModel' };
  const colon = text.indexOf(':');
  const id = colon >= 0 ? text.slice(0, colon) : text;
  const tag = colon >= 0 ? text.slice(colon + 1) : '';
  const segs = id.split('/');
  if (segs.length < 2) return { kind: 'error', reason: segs[0] ? 'badRepo' : 'empty' };
  const repo = repoFrom(segs[0], segs[1]);
  if (!repo) return { kind: 'error', reason: 'badRepo' };
  if (segs.length > 2) {
    const file = segs.slice(2).join('/');
    if (file.split('/').some((p) => !p || p === '.' || p === '..')) return { kind: 'error', reason: 'badRepo' };
    if (!isGguf(file)) return { kind: 'error', reason: 'notGguf' };
    return { kind: 'hf', repo, file, quant: null };
  }
  if (!tag) return { kind: 'hf', repo, file: null, quant: null };
  if (isGguf(tag)) return { kind: 'hf', repo, file: tag, quant: null };
  if (!/^[A-Za-z0-9_.-]{1,40}$/.test(tag)) return { kind: 'error', reason: 'badRepo' };
  return { kind: 'hf', repo, file: null, quant: tag };
}

/** One file choice the model service offers for a repository (its `search/repo` groups, projectors and non-GGUF left out). */
export interface RepoChoice { key: string; quant: string | null; path: string; bytes: number; shards: number | null; shardBase: string; fit: string | null }

export interface RepoGroupLike {
  shardBase?: unknown; shards?: unknown; bytes?: unknown; quant?: unknown; projector?: unknown;
  files?: unknown; fit?: unknown;
}

/** The download choices in a repository, as the model service lists them. */
export function repoChoices(groups: unknown): RepoChoice[] {
  if (!Array.isArray(groups)) return [];
  const out: RepoChoice[] = [];
  for (const g of groups as RepoGroupLike[]) {
    if (!g || typeof g !== 'object' || g.projector === true) continue;
    const files = Array.isArray(g.files) ? (g.files as { path?: unknown; bytes?: unknown }[]) : [];
    const first = files[0];
    const path = first && typeof first.path === 'string' ? first.path : '';
    if (!isGguf(path)) continue;
    const fits = Array.isArray(g.fit) ? (g.fit as { verdict?: unknown }[]).map((f) => (typeof f?.verdict === 'string' ? f.verdict : '')).filter(Boolean) : [];
    // The best verdict across the machines the service measured.
    const fit = ['fits', 'tight', 'oom', 'impossible'].find((v) => fits.includes(v)) ?? null;
    const bytes = typeof g.bytes === 'number' ? g.bytes : files.reduce((n, f) => n + (typeof f.bytes === 'number' ? f.bytes : 0), 0);
    out.push({
      key: typeof g.shardBase === 'string' && g.shardBase ? g.shardBase : path,
      quant: typeof g.quant === 'string' && g.quant ? g.quant : null,
      path, bytes,
      shards: typeof g.shards === 'number' && g.shards > 1 ? g.shards : null,
      shardBase: typeof g.shardBase === 'string' ? g.shardBase : '',
      fit,
    });
  }
  return out;
}

/** Which choice to select first: the pasted file, then the pasted quant, then the first that fits, then the first. */
export function preferredChoice(choices: RepoChoice[], want: { file: string | null; quant: string | null }): RepoChoice | null {
  if (choices.length === 0) return null;
  const lower = (s: string | null) => (s ?? '').toLowerCase();
  if (want.file) {
    const f = lower(want.file);
    const hit = choices.find((c) => lower(c.path) === f || lower(c.path).endsWith(`/${f}`) || lower(c.path.split('/').pop() ?? '') === f.split('/').pop());
    if (hit) return hit;
  }
  if (want.quant) {
    const q = lower(want.quant);
    const hit = choices.find((c) => lower(c.quant) === q) ?? choices.find((c) => lower(c.path).includes(q));
    if (hit) return hit;
  }
  return choices.find((c) => c.fit === 'fits') ?? choices[0];
}

/** Whether a choice is the file or quant that was pasted. */
export function isWantedChoice(c: RepoChoice, want: { file: string | null; quant: string | null }): boolean {
  const base = (p: string) => (p.split('/').pop() ?? p).toLowerCase();
  if (want.file) return c.path.toLowerCase() === want.file.toLowerCase() || base(c.path) === base(want.file);
  return !!want.quant && ((c.quant ?? '').toLowerCase() === want.quant.toLowerCase() || c.path.toLowerCase().includes(want.quant.toLowerCase()));
}

/** The request body the model service's `downloads` route takes for one choice. */
export function downloadBody(repo: string, c: RepoChoice): Record<string, unknown> {
  return c.shards ? { repo, shardBase: c.shardBase } : { repo, path: c.path };
}

/** Size ceiling for drafter/MTP head name matching, matching the server (`HEAD_MAX_BYTES = 2 GiB`). */
const HEAD_MAX_BYTES = 2 * 1024 * 1024 * 1024;
const ALWAYS_COMPANION = /mmproj|imatrix/i;
const VECTOR_OR_PROJECTOR = /(?:^|[-_./])(?:projector|control[-_]?vector|controlvector|steering[-_]?vector|steering)(?:$|[-_./])/i;
const NEGATED_DRAFT_OR_MTP = /(?:nomtp|no[-_]mtp|nodraft|no[-_]draft)/;
const DRAFT_OR_MTP_HINT = /-draft[-.]|_draft_|\.draft\.|-mtp[-.]|_mtp_|\.mtp\.|draft[-_]head|mtp[-_]head/;

/** Vision projectors and imatrix files are always companions regardless of size or repository card metadata. */
export function isAlwaysCompanion(filename: string): boolean {
  const base = (filename.split('/').pop() ?? filename).trim();
  return isGguf(base) && ALWAYS_COMPANION.test(base);
}

/** Server-aligned display rule (mirrors rs/bins/noevia-model-manager/src/sections/mod.rs & model-autoconfig/src/files.rs):
 *  used ONLY to word a finished non-unregistered file as a helper vs plain download, never to decide setup. */
export function isHelperDownloadName(filename: string, bytes?: number | null): boolean {
  const base = (filename.split('/').pop() ?? filename).trim();
  if (!isGguf(base)) return false;
  if (ALWAYS_COMPANION.test(base) || VECTOR_OR_PROJECTOR.test(base)) return true;
  const low = base.toLowerCase();
  const stem = low.replace(/\.gguf$/i, '');
  const tokens = stem.split(/[-_./\s]+/).filter(Boolean);
  if (tokens.some((tok) => /^dflash\d*$/.test(tok)) && tokens.some((tok) => /^tap\d+$/.test(tok))) return true;
  if (NEGATED_DRAFT_OR_MTP.test(low)) return false;
  if (bytes != null && bytes > HEAD_MAX_BYTES) return false;
  if (DRAFT_OR_MTP_HINT.test(low)) return true;
  const dashParts = stem.replace(/_/g, '-').split('-').filter(Boolean);
  const first = dashParts[0], last = dashParts[dashParts.length - 1];
  if (first === 'draft' || last === 'draft' || first === 'mtp' || last === 'mtp') return true;
  return tokens.some((tok) => tok === 'medusa' || tok === 'drafter' || /^(?:dflash|dspark|eagle)\d*$/.test(tok));
}

/** A GGUF file that does not look like a helper file, and the settings section it gets. */
export const isModelFile = (filename: string, bytes?: number | null): boolean => isGguf(filename) && !isHelperDownloadName(filename, bytes);
export const sectionFor = (filename: string) => (filename.split('/').pop() ?? '').replace(/\.gguf$/i, '').replace(/-\d{5}-of-\d{5}$/, '');

/** Parse `-00001-of-00002.gguf` shard suffix (1-indexed part and total). Null for single-file models. */
export function parseShardInfo(filename: string): { part: number; total: number } | null {
  const base = (filename.split('/').pop() ?? filename).trim();
  const m = /-(\d{5})-of-(\d{5})\.gguf$/i.exec(base);
  if (!m) return null;
  const part = Number(m[1]);
  const total = Number(m[2]);
  if (!(part >= 1 && total > 1 && part <= total)) return null;
  return { part, total };
}
