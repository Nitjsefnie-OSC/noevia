// The Models page's list: every kind of model and what does it on this server (owner, Dec 27, 2026: "what needs to be in the models page along with the
// actual models behind it"). Pure rules, no React, no network. No model's name is written here: each one comes from what the server says, and where the server
// says nothing, the page says that, never "nothing here" and never "ready".
import type { InstalledModel } from '../../shared/types';
import type { ServiceAssignment, ServiceId } from '../../shared/models/assignments';
import { isChatKindRow } from '../../shared/model-kind';
import { isPending, isResident, isSleeping } from '../../shared/model-residency';

/** `ready`: it answers now. `waiting`: it is here and starts when it is needed. `idle`: here, not loaded. `rules`: fixed rules do it, no model.
 *  `none`: the server knows of none. `unknown`: the server doesn't say. */
export type RoleState = 'ready' | 'waiting' | 'idle' | 'pending' | 'loading' | 'switching' | 'missing' | 'failed' | 'off' | 'rules' | 'none' | 'unknown';
export type GroupId = 'talks' | 'finds' | 'sees' | 'hears' | 'acts' | 'checks' | 'cloud';
export type RoleId = 'brain' | 'draft' | 'others' | 'meaning' | 'exact' | 'best' | 'pictures' | 'scans' | 'documents' | 'draws' | 'video' | 'space'
  | 'voiceIn' | 'voiceOut' | 'notices' | 'music' | 'makesMusic' | 'router' | 'chooses' | 'screen' | 'private' | 'sensitive' | 'form' | 'outside';

export interface KindModel { name: string; full: string; state: RoleState }
export interface KindRole { id: RoleId; models: KindModel[]; state: RoleState }
export interface KindGroup { id: GroupId; roles: KindRole[]; main: string[]; state: RoleState }

/** Known helper locations from PR #4926 (`processor`, `cards`, `AI chip`). Any other value is dropped so raw text is never shown. */
export type HelperWhere = 'processor' | 'cards' | 'aiChip';

/** A helper outside the model folder, as GET /api/models/helpers lists it (hearing, speaking, drawing …). */
export interface Helper { name: string; roles: string[]; state: RoleState; where: HelperWhere | null; sizeBytes: number | null; usedBy: string[] }

const NOISE = /^(v\d+(\.\d+)*[a-z]*|unbound|uncensored|abliterated|preview|instruct|chat|it|gguf|gsq|rco|ud|base|hf|i?q\d.*|bf16|f16|fp16|int\d+|mxfp.*|a\d+(\.\d+)?b)$/i;
const SIZE = /^e?\d+(\.\d+)?b$/i;
const partsOf = (full: string): string[] => full.replace(/\.gguf$/i, '').replace(/\.(?=i?q\d)/gi, '-').split(/[-\s]+/).filter(Boolean);
/** The words of a name before its size and its technical part; with the size, if wanted. Numbers of a version ("3.1") belong to the name. */
function plain(full: string, withSize: boolean): string {
  const out: string[] = [];
  for (const [i, p] of partsOf(full).entries()) { if (i && SIZE.test(p)) { if (withSize) out.push(p); break; } if (i && NOISE.test(p)) break; out.push(p); }
  return out.join(' ');
}
/** "Name4-35B-A3B-v1.4-Q4_K_M" → "Name4". Two models are never called the same: then with the size, then with what only this one has, then in full. */
export function shortName(full: string, others: readonly string[] = []): string {
  const rest = others.filter((o) => o !== full);
  for (const size of [false, true]) { const name = plain(full, size); if (!rest.some((o) => plain(o, size) === name)) return name; }
  const name = plain(full, true), twins = rest.filter((o) => plain(o, true) === name).map((o) => new Set(partsOf(o).map((x) => x.toLowerCase())));
  const own = partsOf(full).filter((x) => twins.every((t) => !t.has(x.toLowerCase())));
  return own.length ? `${name} (${own.join(' ')})` : full;
}

/** A helper of one model is called by what it has beyond that model's name: "Name4-35B-A3B-Helper2-tap1-Q8_0" → "Helper2 tap1". */
export function helperName(full: string, target: string): string {
  const theirs = new Set(partsOf(target).map((x) => x.toLowerCase()));
  return partsOf(full).filter((p) => !theirs.has(p.toLowerCase()) && !NOISE.test(p) && !SIZE.test(p)).join(' ') || shortName(full);
}

/** What is wrong, first; then what is on its way; then what works. */
const ORDER: readonly RoleState[] = ['missing', 'failed', 'unknown', 'switching', 'loading', 'ready', 'waiting', 'idle', 'pending', 'off'];
const worst = (states: readonly RoleState[]): RoleState => ORDER.find((s) => states.includes(s)) ?? 'unknown';
const of = (id: RoleId, models: KindModel[], empty: RoleState): KindRole => ({ id, models, state: models.length ? worst(models.map((m) => m.state)) : empty });
export const WRONG: ReadonlySet<RoleState> = new Set(['missing', 'failed']);

/** What the server says of one chat model. Asleep: it is there, and the next message wakes it. */
function chatState(m: InstalledModel): RoleState {
  if (m.failed || m.status === 'failed' || m.loadProblem?.trim() || m.exitCode || m.exit_code) return 'failed';
  if (isPending(m)) return 'pending';
  if (m.status === 'loading') return 'loading';
  if (isSleeping(m)) return 'waiting';
  return isResident(m) ? 'ready' : 'idle';
}

const SERVICE: Record<ServiceAssignment['state'], RoleState> = { active: 'ready', switching: 'switching', missing: 'missing', off: 'off', unloaded: 'waiting' };

/** `helpers` null: the server has no such list (an older one). `helped`: loaded models whose engine counts words a speed helper guessed ahead. */
export function modelKinds(installed: readonly InstalledModel[], services: readonly ServiceAssignment[], helpers: readonly Helper[] | null, helped: readonly string[] = []): KindGroup[] {
  const here = installed.filter((m) => !m.missingFile && !m.servedElsewhere && !m.system);
  const chat = here.filter((m) => isChatKindRow(m)).map((m) => ({ m, state: chatState(m) }));
  const names = chat.map((x) => x.m.name), up = chat.filter((x) => x.state !== 'idle' && x.state !== 'pending' && x.state !== 'failed'), upNames = up.map((x) => x.m.name);
  const as = (x: { m: InstalledModel; state: RoleState }, among: readonly string[]): KindModel => ({ name: shortName(x.m.name, among), full: x.m.name, state: x.state });
  const seeing = chat.filter((x) => x.m.kind === 'vision' || x.m.labels.includes('vision'));
  // The list names a speed helper and its model, not whether the engine uses it: only one that is loaded itself is called ready.
  const named = here.filter((m) => m.kind === 'drafter' && m.targetModel && upNames.includes(m.targetModel))
    .map((m): KindModel => { const state = chatState(m); return { name: helperName(m.name, m.targetModel!), full: m.name, state: state === 'idle' ? 'unknown' : state }; });
  // Many servers list their speed helpers without saying whose they are. That one works, the engine's own count says; which one, nobody does.
  // It is awake or asleep with its model. A helper that has a name, and perhaps a fault, is never put aside for this.
  const beside = named.length ? undefined : ['ready', 'waiting'].map((s) => up.find((x) => x.state === s && helped.includes(x.m.name))).find(Boolean);
  const drafts: KindModel[] = beside ? [{ name: '', full: '', state: beside.state }] : named;
  // A check that shares the decision service uses that one's model. One that works without a name has an empty one, and the page calls it built in.
  const modelOf = (s: ServiceAssignment): string => s.model ?? (s.shared ? services.find((x) => x.id === 'decision')?.model ?? '' : '');
  const service = (id: ServiceId): KindModel[] => services.filter((s) => s.id === id && (modelOf(s) || s.state !== 'off')).map((s) => ({ name: modelOf(s) && shortName(modelOf(s)), full: modelOf(s), state: SERVICE[s.state] ?? 'unknown' }));
  const known: RoleState = helpers ? 'none' : 'unknown';
  const helper = (role: RoleId): KindModel[] => (helpers ?? []).filter((h) => h.roles.includes(role)).map((h) => ({ name: h.name, full: h.name, state: h.state }));
  const has = (id: ServiceId): RoleState => (services.some((s) => s.id === id) ? 'off' : 'unknown');
  const group = (id: GroupId, roles: KindRole[], first: RoleId[]): KindGroup => {
    const lead = first.map((r) => roles.find((x) => x.id === r)!).filter((r) => r.models.some((m) => m.state !== 'off'));
    const main = [...new Set(lead.flatMap((r) => r.models.filter((m) => m.state !== 'off').slice(0, 2).map((m) => m.name)))].filter(Boolean).slice(0, 3);
    const wrong = roles.find((r) => WRONG.has(r.state)), some = roles.find((r) => r.models.length);
    const states = lead.map((r) => r.state), moving = roles.map((r) => r.state).find((x) => x === 'switching' || x === 'loading') ?? states.find((x) => x === 'unknown');
    return { id, roles, main, state: wrong?.state ?? moving ?? states[0] ?? some?.state ?? (['unknown', 'off', 'rules'] as const).find((x) => roles.some((r) => r.state === x)) ?? 'none' };
  };
  return [
    group('talks', [
      of('brain', up.map((x) => as(x, upNames)), 'none'), of('draft', drafts, here.some((m) => m.kind === 'drafter') ? 'unknown' : 'none'), of('others', chat.filter((x) => !up.includes(x)).map((x) => as(x, names)), 'none'),
    ], [up.length ? 'brain' : 'others']),
    group('finds', [of('meaning', service('embedding'), has('embedding')), { id: 'exact', models: [], state: 'rules' }, of('best', service('reranker'), has('reranker'))], ['meaning', 'best']),
    group('sees', [
      of('pictures', (seeing.some((x) => up.includes(x)) ? seeing.filter((x) => up.includes(x)) : seeing).map((x) => as(x, up.includes(x) ? upNames : names)), 'none'),
      of('scans', service('ocr'), has('ocr')), of('documents', service('documents'), has('documents')),
      of('draws', helper('draws'), known), of('video', helper('video'), known), of('space', helper('space'), known),
    ], ['pictures', 'draws']),
    group('hears', (['voiceIn', 'voiceOut', 'notices', 'music', 'makesMusic'] as const).map((r) => of(r, helper(r), known)), ['voiceIn', 'voiceOut']),
    group('acts', [of('router', helper('router'), known), of('chooses', service('decision'), has('decision')), of('screen', helper('screen'), known)], ['router', 'chooses']),
    group('checks', [{ id: 'private', models: [], state: 'rules' }, of('sensitive', service('sensitivity'), has('sensitivity')), { id: 'form', models: [], state: 'rules' }], ['sensitive']),
  ];
}

const STATES: readonly RoleState[] = ['ready', 'waiting', 'idle', 'switching', 'loading', 'missing', 'failed', 'off'];
const WHERE_MAP: Record<string, HelperWhere> = { processor: 'processor', cards: 'cards', 'ai chip': 'aiChip' };
const str = (v: unknown): string => (typeof v === 'string' ? v : '');
const words = (v: unknown): string[] => (Array.isArray(v) ? v.filter((x): x is string => typeof x === 'string') : []);

/** Only the three known locations from GET /api/models/helpers; any unknown value returns null so nothing is shown. */
export function parseHelperWhere(raw: unknown): HelperWhere | null {
  if (typeof raw !== 'string') return null;
  return WHERE_MAP[raw.trim().toLowerCase()] ?? null;
}

/** The server's list of helpers; anything that isn't one is null, so that nothing is taken for "there is none". */
export function parseHelpers(raw: unknown): Helper[] | null {
  const rows = (raw as { helpers?: unknown } | null)?.helpers;
  if (!Array.isArray(rows)) return null;
  return rows.filter((r): r is Record<string, unknown> => !!r && typeof r === 'object' && !!str((r as { name?: unknown }).name)).map((r) => ({
    name: str(r.name), roles: words(r.roles), state: STATES.includes(r.state as RoleState) ? r.state as RoleState : 'unknown', where: parseHelperWhere(r.where),
    sizeBytes: typeof r.sizeBytes === 'number' && r.sizeBytes > 0 ? r.sizeBytes : null, usedBy: words(r.usedBy),
  }));
}
