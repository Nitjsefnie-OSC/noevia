// The Models page's list: every kind of model and what does it on this server (owner, Dec 27, 2026: "what needs to be in the models page along with the
// actual models behind it"). Pure rules, no React, no network. No model's name is written here: each one comes from what the server says, and where the server
// says nothing, the page says that, never "nothing here" and never "ready".
import type { InstalledModel } from '../../shared/types';
import type { ServiceAssignment, ServiceId } from '../../shared/models/assignments';
import { isResident } from '../../shared/model-residency';

/** `ready`: it answers now. `waiting`: it is here and starts when it is needed. `idle`: here, not loaded. `rules`: fixed rules do it, no model.
 *  `none`: the server knows of none. `unknown`: the server doesn't say. */
export type RoleState = 'ready' | 'waiting' | 'idle' | 'switching' | 'missing' | 'off' | 'rules' | 'none' | 'unknown';
export type GroupId = 'talks' | 'finds' | 'sees' | 'hears' | 'acts' | 'checks' | 'cloud';
export type RoleId = 'brain' | 'draft' | 'others' | 'meaning' | 'exact' | 'best' | 'pictures' | 'scans' | 'documents' | 'draws' | 'video' | 'space'
  | 'voiceIn' | 'voiceOut' | 'notices' | 'music' | 'makesMusic' | 'router' | 'chooses' | 'screen' | 'private' | 'sensitive' | 'form' | 'outside';

export interface KindModel { name: string; full: string; state: RoleState }
export interface KindRole { id: RoleId; models: KindModel[]; state: RoleState }
export interface KindGroup { id: GroupId; roles: KindRole[]; main: string[]; state: RoleState }

/** A helper outside the model folder, as GET /api/models/helpers lists it (hearing, speaking, drawing …). */
export interface Helper { name: string; roles: string[]; state: RoleState; where: string | null; sizeBytes: number | null; usedBy: string[] }

const NOISE = /^(v?\d+(\.\d+)+[a-z]*|v\d+|unbound|uncensored|abliterated|preview|instruct|chat|it|gguf|gsq|rco|ud|base|hf|i?q\d.*|bf16|f16|fp16|int\d+|mxfp.*|a\d+(\.\d+)?b)$/i;
const SIZE = /^e?\d+(\.\d+)?b$/i;
/** "Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M" → "Qwen4"; the size stays only where two models would be called the same (`others`). */
export function shortName(full: string, others: readonly string[] = []): string {
  const parts = full.replace(/\.gguf$/i, '').split(/[-\s]+/);
  const plain = (all: string[], withSize: boolean): string => {
    const out: string[] = [];
    for (const [i, p] of all.entries()) { if (i && SIZE.test(p)) { if (withSize) out.push(p); break; } if (i && NOISE.test(p) && !/^\d+$/.test(p)) break; out.push(p); }
    return out.join(' ');
  };
  const short = plain(parts, false);
  return others.some((o) => o !== full && plain(o.replace(/\.gguf$/i, '').split(/[-\s]+/), false) === short) ? plain(parts, true) : short;
}

/** A helper of one model is called by what it has beyond that model's name: "Qwen4-35B-A3B-DFlash2-tap1-Q8_0" → "DFlash2 tap1". */
export function helperName(full: string, target: string): string {
  const theirs = new Set(target.toLowerCase().split(/[-\s]+/));
  return full.replace(/\.gguf$/i, '').split(/[-\s]+/).filter((p) => !theirs.has(p.toLowerCase()) && !NOISE.test(p) && !SIZE.test(p)).join(' ') || shortName(full);
}

const of = (id: RoleId, models: KindModel[], empty: RoleState): KindRole => ({ id, models, state: models.length ? worst(models) : empty });
/** What a line with several models says: what doesn't work first, then what is ready. */
function worst(models: readonly KindModel[]): RoleState {
  for (const s of ['missing', 'switching', 'ready', 'waiting', 'idle', 'off'] as const) if (models.some((m) => m.state === s)) return s;
  return models[0]?.state ?? 'unknown';
}

const SERVICE: Record<ServiceAssignment['state'], RoleState> = { active: 'ready', switching: 'switching', missing: 'missing', off: 'off', unloaded: 'waiting' };

/** `helpers` null: the server has no such list (an older one). */
export function modelKinds(installed: readonly InstalledModel[], services: readonly ServiceAssignment[], helpers: readonly Helper[] | null): KindGroup[] {
  const here = installed.filter((m) => !m.missingFile && !m.servedElsewhere && !m.system);
  const drafts = here.filter((m) => m.kind === 'drafter');
  const chat = here.filter((m) => m.chatCapable !== false && !['drafter', 'projector', 'embedding', 'reranker', 'decision', 'control', 'system'].includes(m.kind ?? ''));
  const names = chat.map((m) => m.name);
  const as = (m: InstalledModel, state: RoleState): KindModel => ({ name: shortName(m.name, names), full: m.name, state });
  const loaded = chat.filter(isResident), rest = chat.filter((m) => !isResident(m));
  const brain = loaded.map((m) => as(m, 'ready'));
  // A check that shares the decision service uses that one's model. One that works without a name has an empty one, and the page calls it built in.
  const modelOf = (s: ServiceAssignment): string => s.model ?? (s.shared ? services.find((x) => x.id === 'decision')?.model ?? '' : '');
  const service = (id: ServiceId): KindModel[] => services.filter((s) => s.id === id && (modelOf(s) || s.state !== 'off')).map((s) => ({ name: modelOf(s) && shortName(modelOf(s)), full: modelOf(s), state: SERVICE[s.state] ?? 'unknown' }));
  const known: RoleState = helpers ? 'none' : 'unknown';
  const helper = (role: RoleId): KindModel[] => (helpers ?? []).filter((h) => h.roles.includes(role)).map((h) => ({ name: h.name, full: h.name, state: h.state }));
  const has = (id: ServiceId): RoleState => (services.some((s) => s.id === id) ? 'off' : 'unknown');
  const group = (id: GroupId, roles: KindRole[], first: RoleId[]): KindGroup => {
    const lead = first.map((r) => roles.find((x) => x.id === r)!).filter((r) => r.models.length);
    const broken = roles.find((r) => r.state === 'missing');
    const main = [...new Set(lead.flatMap((r) => r.models.slice(0, 2).map((m) => m.name)))].filter(Boolean).slice(0, 3);
    return { id, roles, main, state: broken ? 'missing' : lead[0]?.state ?? (roles.some((r) => r.models.length) ? roles.find((r) => r.models.length)!.state : roles.every((r) => r.state === 'none') ? 'none' : 'unknown') };
  };
  return [
    group('talks', [
      of('brain', brain, 'none'),
      of('draft', drafts.filter((m) => m.targetModel && loaded.some((x) => x.name === m.targetModel)).map((m) => ({ ...as(m, 'ready'), name: helperName(m.name, m.targetModel!) })), 'none'),
      of('others', rest.map((m) => as(m, m.failed ? 'missing' : 'idle')), 'none'),
    ], [loaded.length ? 'brain' : 'others']),
    group('finds', [of('meaning', service('embedding'), has('embedding')), { id: 'exact', models: [], state: 'rules' }, of('best', service('reranker'), has('reranker'))], ['meaning', 'best']),
    group('sees', [
      of('pictures', loaded.filter((m) => m.kind === 'vision' || m.labels.includes('vision')).map((m) => as(m, 'ready')), 'none'),
      of('scans', service('ocr'), has('ocr')), of('documents', service('documents'), has('documents')),
      of('draws', helper('draws'), known), of('video', helper('video'), known), of('space', helper('space'), known),
    ], ['pictures', 'draws']),
    group('hears', (['voiceIn', 'voiceOut', 'notices', 'music', 'makesMusic'] as const).map((r) => of(r, helper(r), known)), ['voiceIn', 'voiceOut']),
    group('acts', [of('router', helper('router'), known), of('chooses', service('decision'), has('decision')), of('screen', helper('screen'), known)], ['router', 'chooses']),
    group('checks', [{ id: 'private', models: [], state: 'rules' }, of('sensitive', service('sensitivity'), has('sensitivity')), { id: 'form', models: [], state: 'rules' }], ['sensitive']),
  ];
}

const STATES: readonly RoleState[] = ['ready', 'waiting', 'idle', 'switching', 'missing', 'off'];
const str = (v: unknown): string => (typeof v === 'string' ? v : '');
const words = (v: unknown): string[] => (Array.isArray(v) ? v.filter((x): x is string => typeof x === 'string') : []);
/** The server's list of helpers; anything that isn't one is null, so that nothing is taken for "there is none". */
export function parseHelpers(raw: unknown): Helper[] | null {
  const rows = (raw as { helpers?: unknown } | null)?.helpers;
  if (!Array.isArray(rows)) return null;
  return rows.filter((r): r is Record<string, unknown> => !!r && typeof r === 'object' && !!str((r as { name?: unknown }).name)).map((r) => ({
    name: str(r.name), roles: words(r.roles), state: STATES.includes(r.state as RoleState) ? r.state as RoleState : 'unknown', where: str(r.where) || null,
    sizeBytes: typeof r.sizeBytes === 'number' && r.sizeBytes > 0 ? r.sizeBytes : null, usedBy: words(r.usedBy),
  }));
}
