// Live things shared between him and Novie (server: rs/bins/noevia-server/src/novie_tab/things.rs, FORMAT.md section 15).
//
// Simple core per list: `server` (newest snapshot from the door, never a lower rev) and `mine` (an ordered list of his
// changes not known to be saved). What he sees is always computed by `applyChanges(active, server)` with no stored draft.
// One sender per list sends changes in order; `stepBack` is a change in the same line so nothing overtakes.
// Everything lives in memory for the current account and browser tab and is wiped on lock, sign-out or account switch.
import { useSyncExternalStore } from 'react';
import { apiFetch } from '../../shared/api';

const BASE = '/api/novie-tab';
const DEBOUNCE_MS = 250;
const POLL_MS = 2000;
const MAX_LIST_ITEMS = 200;
const MAX_ITEM_TEXT = 200;
const MAX_KNOWN_REVS = 16;

/** Exact same disallowed character set as rs/bins/noevia-server/src/novie_tab/things.rs (`PlainLine`).
 *  Allows multi-sign emoji (U+200D ZWJ, U+FE0F VS-16, skin tones, flags); refuses controls, LS/PS, and other invisibles. */
const DISALLOWED_TEXT_CHAR =
  /[\u0000-\u001f\u007f-\u009f\u00ad\u061c\u180e\u200b\u200c\u200e\u200f\u2028-\u202e\u2060-\u206f\ufeff\ufff9-\ufffb\u{e0000}-\u{e007f}]/u;

export interface ThingRef { thing: string; title: string }
export interface ThingRev { thing: string; rev: number }
export interface ListItem { text: string; done: boolean }
export interface ListPart { kind: 'list'; name: string; label?: string }
export type ThingPart = ListPart | { kind: string; name?: unknown; label?: unknown };
export const isListPart = (p: ThingPart): p is ListPart => p.kind === 'list' && typeof p.name === 'string';
export interface ThingLook { title: string; parts: ThingPart[] }
export interface ThingLast { added: string[]; removed: string[]; ticked: string[]; unticked: string[] }

export interface ThingSnapshot {
  thing: string;
  rev: number;
  look: ThingLook;
  values: Record<string, ListItem[]>;
  by: 'him' | 'her';
  at: string;
  back: boolean;
  last: ThingLast;
}

export interface PendingOp {
  part: string;
  kind: 'tick' | 'untick' | 'add' | 'back';
  text: string;
  index?: number;
}

export interface ThingConflict {
  kind: 'changed' | 'uncertain';
  /** Who saved the newer version when kind === 'changed' ('her' or 'him' from another device). */
  by?: 'him' | 'her';
  baseRev: number;
  ops: PendingOp[];
  /** True when at least one non-back, non-blocked unsaved change can be repeated with "Make it again". */
  canRepeat: boolean;
  /** True when duplicate item texts made repeating automatically ambiguous. */
  ambiguous?: boolean;
  /** Item texts that were removed before his tick/untick could be repeated. */
  missing?: string[];
  /** True when an add couldn't be repeated because the list already holds 200 items. */
  full?: boolean;
}

export type ThingNotice = 'bad_thing' | 'load_failed' | 'lost';

export interface NovieThingsState {
  openId: string | null;
  openIds: string[];
  items: Record<string, ThingSnapshot>;
  loading: Record<string, boolean>;
  saving: Record<string, boolean>;
  /** Input draft per thingId -> partName, preserved across background refreshes and restored on bad_thing. */
  inputs: Record<string, Record<string, string>>;
  /** Set only when the latest rev of a thing was his own step-back in this browser window. */
  ownBackRev: Record<string, number>;
  conflicts: Record<string, ThingConflict>;
  notices: Record<string, ThingNotice>;
  closedNotice: { title: string } | null;
}

export interface ThingsDeps {
  fetch: (path: string, init?: RequestInit) => Promise<Response>;
  later: (fn: () => void, ms: number) => () => void;
  visible: () => boolean;
  now: () => number;
  debounceMs?: number;
  pollMs?: number;
  onLocked?: () => void;
}

const realDeps: ThingsDeps = {
  fetch: (path, init) => apiFetch(path, init),
  later: (fn, ms) => { const id = setTimeout(fn, ms); return () => clearTimeout(id); },
  visible: () => typeof document === 'undefined' || document.visibilityState === 'visible',
  now: () => Date.now(),
};

const EMPTY: NovieThingsState = {
  openId: null,
  openIds: [],
  items: {},
  loading: {},
  saving: {},
  inputs: {},
  ownBackRev: {},
  conflicts: {},
  notices: {},
  closedNotice: null,
};

type ChangeStatus = 'queued' | 'sending' | 'unsaved';
type BlockReason = 'ambiguous' | 'missing' | 'full';

interface MyChange {
  id: number;
  kind: 'tick' | 'untick' | 'add' | 'back';
  part: string;
  text: string;
  /** The rev this change will be sent against (pinned until confirmed or explicitly repeated). */
  builtAtRev: number;
  /** For tick/untick on a server item: the rev and list texts when he clicked it. */
  origBaseRev?: number;
  origIndex?: number;
  origBaseTexts?: string[];
  /** For tick/untick on an item added by an earlier unsaved `add` change in `mine`. */
  addedChangeId?: number;
  /** For `back`: values of `builtAtRev - 1` if seen in this session, for exact uncertain verification. */
  expectedBackValues?: Record<string, ListItem[]>;
  status: ChangeStatus;
  reason?: 'changed' | 'uncertain';
  conflictBy?: 'him' | 'her';
  blocked?: BlockReason;
  sentBaseRev?: number;
}

interface ListCore {
  server: ThingSnapshot;
  /** In-memory snapshots of recently seen revs for this list (wiped on clear). */
  knownValues: Map<number, Record<string, ListItem[]>>;
  /** Ordered list of his changes not yet known to be saved. */
  mine: MyChange[];
  debounceCancel: (() => void) | null;
  senderPromise: Promise<void> | null;
}

interface AppliedItem {
  text: string;
  done: boolean;
  serverIndex?: number;
  fromChangeId?: number;
}

interface ApplyResult {
  values: Record<string, ListItem[]>;
  meta: Record<string, AppliedItem[]>;
  addedAt: Map<number, { part: string; index: number }>;
  blocked: Map<number, BlockReason>;
}

const cloneValues = (v: Record<string, ListItem[]>): Record<string, ListItem[]> => {
  const out: Record<string, ListItem[]> = {};
  for (const [k, list] of Object.entries(v)) out[k] = list.map((it) => ({ text: it.text, done: it.done }));
  return out;
};

const listsEqual = (a: ListItem[] | undefined, b: ListItem[] | undefined): boolean => {
  if (!a || !b || a.length !== b.length) return false;
  for (let i = 0; i < a.length; i += 1) {
    if (a[i]!.text !== b[i]!.text || a[i]!.done !== b[i]!.done) return false;
  }
  return true;
};

const valuesEqual = (a: Record<string, ListItem[]>, b: Record<string, ListItem[]>): boolean => {
  const keysA = Object.keys(a), keysB = Object.keys(b);
  if (keysA.length !== keysB.length) return false;
  return keysA.every((k) => listsEqual(a[k], b[k]));
};

/** True when `actual` holds every changed part in `expected` item-for-item. */
const partsMatch = (actual: Record<string, ListItem[]>, expected: Record<string, ListItem[]>): boolean =>
  Object.entries(expected).every(([k, list]) => listsEqual(actual[k], list));

/** Validates the shape of a ThingSnapshot returned by the server so malformed 200 bodies are caught as uncertain. */
function isValidSnapshot(raw: unknown): raw is ThingSnapshot {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return false;
  const s = raw as Record<string, unknown>;
  if (typeof s.thing !== 'string' || typeof s.rev !== 'number' || !Number.isInteger(s.rev) || s.rev < 1) return false;
  if (!s.look || typeof s.look !== 'object' || !Array.isArray((s.look as ThingLook).parts)) return false;
  if (!s.values || typeof s.values !== 'object' || Array.isArray(s.values)) return false;
  if (s.by !== 'him' && s.by !== 'her') return false;
  if (typeof s.at !== 'string' || typeof s.back !== 'boolean') return false;
  if (!s.last || typeof s.last !== 'object') return false;
  return true;
}

/** Resolves which item index a tick/untick refers to in `curServerTexts` without guessing among shifted duplicates. */
function resolveTickIndex(
  text: string,
  origIndex: number | undefined,
  origBaseTexts: string[],
  curServerTexts: string[],
): number | 'ambiguous' | 'missing' {
  const curMatches: number[] = [];
  for (let i = 0; i < curServerTexts.length; i += 1) if (curServerTexts[i] === text) curMatches.push(i);
  if (curMatches.length === 0) return 'missing';
  const baseMatches = origBaseTexts.filter((t) => t === text).length;
  if (baseMatches === 1 && curMatches.length === 1) return curMatches[0]!;
  // With duplicate texts, repeating is safe ONLY if the prefix through origIndex kept identical texts in place.
  if (origIndex !== undefined && origIndex < origBaseTexts.length && origIndex < curServerTexts.length) {
    let prefixSame = true;
    for (let i = 0; i <= origIndex; i += 1) {
      if (origBaseTexts[i] !== curServerTexts[i]) { prefixSame = false; break; }
    }
    if (prefixSame) return origIndex;
  }
  return 'ambiguous';
}

/** Pure derivation: computes displayed or outgoing values by applying `changes` in order on top of `baseValues`. */
function applyChanges(changes: MyChange[], baseValues: Record<string, ListItem[]>, baseRev: number): ApplyResult {
  const meta: Record<string, AppliedItem[]> = {};
  const serverTextsByPart: Record<string, string[]> = {};
  for (const [k, list] of Object.entries(baseValues)) {
    meta[k] = list.map((it, idx) => ({ text: it.text, done: it.done, serverIndex: idx }));
    serverTextsByPart[k] = list.map((it) => it.text);
  }
  const addedAt = new Map<number, { part: string; index: number }>();
  const blocked = new Map<number, BlockReason>();

  for (const c of changes) {
    if (c.kind === 'back') continue;
    const list = meta[c.part];
    if (!list) { blocked.set(c.id, 'missing'); continue; }
    if (c.kind === 'add') {
      if (list.length >= MAX_LIST_ITEMS) { blocked.set(c.id, 'full'); continue; }
      const idx = list.length;
      list.push({ text: c.text, done: false, fromChangeId: c.id });
      addedAt.set(c.id, { part: c.part, index: idx });
    } else {
      const wantDone = c.kind === 'tick';
      if (c.addedChangeId !== undefined) {
        const idx = list.findIndex((it) => it.fromChangeId === c.addedChangeId);
        if (idx >= 0) list[idx]!.done = wantDone;
        else blocked.set(c.id, 'missing');
      } else {
        const curServerTexts = serverTextsByPart[c.part] ?? [];
        if (
          c.origBaseRev === baseRev
          && c.origIndex !== undefined
          && c.origIndex < curServerTexts.length
          && curServerTexts[c.origIndex] === c.text
        ) {
          list[c.origIndex]!.done = wantDone;
        } else {
          const target = resolveTickIndex(c.text, c.origIndex, c.origBaseTexts ?? [], curServerTexts);
          if (typeof target === 'number') list[target]!.done = wantDone;
          else blocked.set(c.id, target);
        }
      }
    }
  }

  const values: Record<string, ListItem[]> = {};
  for (const [k, list] of Object.entries(meta)) values[k] = list.map((it) => ({ text: it.text, done: it.done }));
  return { values, meta, addedAt, blocked };
}

/** True when every uncertain non-back change in `batch` is already confirmed in a newer snapshot `snap`. */
function uncertainBatchConfirmed(
  batch: MyChange[],
  sentBaseRev: number,
  baseValues: Record<string, ListItem[]> | undefined,
  snap: ThingSnapshot,
): boolean {
  if (snap.rev <= sentBaseRev) return false;
  // Fast exact path: single rev advance matches the exact values we sent for all touched parts.
  if (baseValues && snap.rev === sentBaseRev + 1) {
    const applied = applyChanges(batch, baseValues, sentBaseRev);
    const touched: Record<string, ListItem[]> = {};
    for (const c of batch) if (c.part && applied.values[c.part]) touched[c.part] = applied.values[c.part]!;
    if (Object.keys(touched).length > 0 && partsMatch(snap.values, touched)) return true;
  }
  // General path (another change may have landed right after ours): check each added item and each base tick.
  const addedDoneById = new Map<number, { part: string; text: string; done: boolean }>();
  for (const c of batch) {
    if (c.kind === 'add') addedDoneById.set(c.id, { part: c.part, text: c.text, done: false });
    else if ((c.kind === 'tick' || c.kind === 'untick') && c.addedChangeId !== undefined) {
      const entry = addedDoneById.get(c.addedChangeId);
      if (!entry) return false;
      entry.done = c.kind === 'tick';
    }
  }
  const needAdds = new Map<string, number>();
  for (const entry of addedDoneById.values()) {
    const key = `${entry.part}\0${entry.done ? '1' : '0'}\0${entry.text}`;
    needAdds.set(key, (needAdds.get(key) ?? 0) + 1);
  }
  for (const [key, need] of needAdds) {
    const sep1 = key.indexOf('\0');
    const sep2 = key.indexOf('\0', sep1 + 1);
    const part = key.slice(0, sep1);
    const wantDone = key.slice(sep1 + 1, sep2) === '1';
    const text = key.slice(sep2 + 1);
    const before = (baseValues?.[part] ?? []).filter((it) => it.text === text && it.done === wantDone).length;
    const now = (snap.values[part] ?? []).filter((it) => it.text === text && it.done === wantDone).length;
    if (now < before + need) return false;
  }
  // Check the LAST desired state for each base item tick/untick (so [tick, untick] does not stay stuck uncertain).
  const lastBaseTick = new Map<string, MyChange>();
  for (const c of batch) {
    if ((c.kind !== 'tick' && c.kind !== 'untick') || c.addedChangeId !== undefined) continue;
    const key = `${c.part}\0${c.origIndex ?? ''}\0${c.text}`;
    lastBaseTick.set(key, c);
  }
  if (addedDoneById.size === 0 && lastBaseTick.size === 0) return false;
  for (const c of lastBaseTick.values()) {
    const curList = snap.values[c.part];
    if (!curList) return false;
    const idx = resolveTickIndex(c.text, c.origIndex, c.origBaseTexts ?? [], curList.map((it) => it.text));
    if (typeof idx !== 'number') return false;
    if (curList[idx]!.done !== (c.kind === 'tick')) return false;
  }
  return true;
}

/** Derives the UI conflict object purely from the `'unsaved'` changes still in `core.mine`. */
function deriveConflict(core: ListCore): ThingConflict | undefined {
  const unsaved = core.mine.filter((c) => c.status === 'unsaved');
  if (unsaved.length === 0) return undefined;
  const ops: PendingOp[] = unsaved.map((c) => ({
    part: c.part,
    kind: c.kind,
    text: c.text,
    ...(c.origIndex !== undefined ? { index: c.origIndex } : {}),
  }));
  const missing = unsaved.filter((c) => c.blocked === 'missing').map((c) => c.text);
  const ambiguous = unsaved.some((c) => c.blocked === 'ambiguous');
  const full = unsaved.some((c) => c.blocked === 'full');
  const canRepeat = unsaved.some((c) => c.kind !== 'back' && !c.blocked);
  const lastWithReason = [...unsaved].reverse().find((c) => c.reason);
  const kind: 'changed' | 'uncertain' = lastWithReason?.reason ?? 'changed';
  const by = kind === 'changed' ? lastWithReason?.conflictBy : undefined;
  const baseRev = unsaved[0]!.sentBaseRev ?? unsaved[0]!.builtAtRev;
  return {
    kind,
    ...(by ? { by } : {}),
    baseRev,
    ops,
    canRepeat,
    ...(ambiguous ? { ambiguous: true } : {}),
    ...(missing.length ? { missing } : {}),
    ...(full ? { full: true } : {}),
  };
}

/** Parses `things` attached under a message or reply (at most 4). Older doors omit it. */
export function thingsOf(raw: unknown): { things?: ThingRef[] } {
  if (!Array.isArray(raw)) return {};
  const things: ThingRef[] = [];
  for (const item of raw) {
    if (things.length >= 4) break;
    if (item && typeof item === 'object' && typeof (item as ThingRef).thing === 'string' && typeof (item as ThingRef).title === 'string') {
      const thing = (item as ThingRef).thing.trim(), title = (item as ThingRef).title.trim();
      if (thing && title) things.push({ thing, title });
    }
  }
  return things.length ? { things } : {};
}

/** Parses `status.things` (`undefined` when the field is absent on older doors or during a door/heartbeat restart). */
export function thingRevsOf(raw: unknown): ThingRev[] | undefined {
  if (raw === undefined || !Array.isArray(raw)) return undefined;
  const out: ThingRev[] = [];
  for (const item of raw) {
    if (item && typeof item === 'object' && typeof (item as ThingRev).thing === 'string' && typeof (item as ThingRev).rev === 'number') {
      out.push({ thing: (item as ThingRev).thing, rev: (item as ThingRev).rev });
    }
  }
  return out;
}

/** Counts ticked and total items across all list parts in a snapshot. */
export function countListProgress(snapshot: ThingSnapshot, values = snapshot.values): { done: number; total: number } {
  let done = 0, total = 0;
  for (const part of snapshot.look.parts) {
    if (!isListPart(part)) continue;
    const list = values[part.name] ?? [];
    total += list.length;
    for (const item of list) if (item.done) done += 1;
  }
  return { done, total };
}

export type TextValidation =
  | { ok: true; text: string }
  | { ok: false; reason: 'empty' | 'too_long' | 'bad_chars' };

/** Validates single-line plain text for adding a list item (exact same rule as server `PlainLine`). */
export function validateNewItemText(raw: string): TextValidation {
  if (DISALLOWED_TEXT_CHAR.test(raw)) return { ok: false, reason: 'bad_chars' };
  const text = raw.trim();
  if (!text || /^[\s\u200d\ufe0f]+$/.test(text)) return { ok: false, reason: 'empty' };
  if ([...text].length > MAX_ITEM_TEXT) return { ok: false, reason: 'too_long' };
  return { ok: true, text };
}

/** Convenience wrapper returning cleaned text or null when invalid. */
export function cleanNewItemText(raw: string): string | null {
  const res = validateNewItemText(raw);
  return res.ok ? res.text : null;
}

export class NovieThingsStore {
  private state: NovieThingsState = EMPTY;
  private readonly listeners = new Set<() => void>();
  private readonly cores = new Map<string, ListCore>();
  private readonly fetchingOne = new Set<string>();
  private fetchingAll: Promise<void> | null = null;
  private pollCancel: (() => void) | null = null;
  private nextChangeId = 0;
  /** Incremented on every clear/lock/dispose so in-flight requests from an older round are dropped cleanly. */
  private round = 0;
  private disposed = false;

  constructor(private readonly deps: ThingsDeps = realDeps) {}

  subscribe = (fn: () => void): (() => void) => {
    this.listeners.add(fn);
    return () => { this.listeners.delete(fn); };
  };

  snapshot = (): NovieThingsState => this.state;

  private emit(patch: Partial<NovieThingsState>): void {
    if (this.disposed) return;
    this.state = { ...this.state, ...patch };
    for (const fn of [...this.listeners]) fn();
  }

  /** Rebuilds the derived view fields (`items`, `conflicts`, `saving`) from `cores` and emits. */
  private syncDerived(extra: Partial<NovieThingsState> = {}): void {
    const items: Record<string, ThingSnapshot> = {};
    const conflicts: Record<string, ThingConflict> = {};
    const saving: Record<string, boolean> = {};
    for (const [id, core] of this.cores) {
      items[id] = core.server;
      const c = deriveConflict(core);
      if (c) conflicts[id] = c;
      if (core.senderPromise !== null) saving[id] = true;
    }
    this.emit({ items, conflicts, saving, ...extra });
  }

  private debounceMs(): number { return this.deps.debounceMs ?? DEBOUNCE_MS; }
  private pollMs(): number { return this.deps.pollMs ?? POLL_MS; }

  private activeChanges(core: ListCore): MyChange[] {
    return core.mine.filter((c) => c.status === 'sending' || c.status === 'queued');
  }

  private hasActiveChanges(thingId: string): boolean {
    const core = this.cores.get(thingId);
    return !!core && (core.senderPromise !== null || core.mine.some((c) => c.status === 'sending' || c.status === 'queued'));
  }

  /** What he sees: ALWAYS computed from `server` + active changes in `mine`. No stored draft. */
  valuesFor(thingId: string): Record<string, ListItem[]> {
    const core = this.cores.get(thingId);
    if (!core) return {};
    const active = this.activeChanges(core);
    if (active.length === 0) return core.server.values;
    return applyChanges(active, core.server.values, core.server.rev).values;
  }

  /** Clears all cached things, bumps the round, and cancels all timers (called on lock, sign-out, or account switch). */
  clear(): void {
    this.round += 1;
    this.stopPoll();
    for (const core of this.cores.values()) core.debounceCancel?.();
    this.cores.clear();
    this.fetchingOne.clear();
    this.fetchingAll = null;
    this.state = EMPTY;
    for (const fn of [...this.listeners]) fn();
  }

  /** Disposes the store permanently. */
  dispose(): void {
    this.clear();
    this.disposed = true;
  }

  /** Syncs open things against `status.things`. Missing (`undefined`) keeps everything as it is; an array omitting a list
   *  closes it only when no change of his is under way. */
  syncStatus(revs: ThingRev[] | undefined): void {
    if (this.disposed || revs === undefined) return;
    const liveIds = new Set(revs.map((r) => r.thing));
    const gone = this.state.openIds.filter((id) => !liveIds.has(id) && !this.hasActiveChanges(id));
    for (const id of gone) this.markClosed(id);
    if (revs.length === 0) return;
    const missing = revs.some((r) => !this.cores.has(r.thing));
    if (missing) {
      void this.fetchAll();
      return;
    }
    for (const r of revs) {
      const core = this.cores.get(r.thing);
      if (core && r.rev > core.server.rev && !this.hasActiveChanges(r.thing)) {
        void this.fetchOne(r.thing);
      }
    }
  }

  /** Called when a reply or history carries thing refs so counts and rail populate promptly. */
  noteRefs(refs: ThingRef[] | undefined): void {
    if (this.disposed || !refs?.length) return;
    if (refs.some((r) => !this.cores.has(r.thing))) void this.fetchAll();
  }

  /** Opens a thing beside the chat (wide) or as a sheet (phone) and starts the 2 s refresh while visible. */
  openThing(thingId: string): void {
    if (this.disposed) return;
    if (this.state.openId && this.state.openId !== thingId && this.hasQueued(this.state.openId)) {
      void this.runSender(this.state.openId);
    }
    this.emit({ openId: thingId, closedNotice: null });
    void this.fetchOne(thingId);
    this.schedulePoll();
  }

  /** Closes the currently open thing, flushing any queued edit immediately and stopping the 2 s refresh. */
  closeThing(): void {
    const id = this.state.openId;
    if (id && this.hasQueued(id)) void this.runSender(id);
    this.stopPoll();
    if (id !== null) this.emit({ openId: null });
  }

  /** Flushes all queued edits immediately (called on hide, close, or pagehide). */
  flushAll(keepalive = false): void {
    if (this.disposed) return;
    for (const id of [...this.cores.keys()]) {
      if (this.hasQueued(id)) void this.runSender(id, keepalive);
    }
  }

  dismissClosedNotice(): void {
    if (this.state.closedNotice) this.emit({ closedNotice: null });
  }

  /** Called on browser visibilitychange: flushes queued edits and stops polling on hide; resumes when visible. */
  onVisibilityChange(): void {
    if (this.disposed) return;
    if (!this.deps.visible()) {
      this.flushAll(true);
      this.stopPoll();
      return;
    }
    if (!this.state.openId) {
      this.stopPoll();
      return;
    }
    const id = this.state.openId;
    if (!this.hasActiveChanges(id)) void this.fetchOne(id);
    this.schedulePoll();
  }

  private hasQueued(thingId: string): boolean {
    const core = this.cores.get(thingId);
    return !!core && core.mine.some((c) => c.status === 'queued');
  }

  private stopPoll(): void {
    this.pollCancel?.();
    this.pollCancel = null;
  }

  private schedulePoll(): void {
    this.stopPoll();
    if (this.disposed || !this.state.openId || !this.deps.visible()) return;
    const id = this.state.openId;
    const myRound = this.round;
    this.pollCancel = this.deps.later(() => {
      this.pollCancel = null;
      if (this.disposed || this.round !== myRound || this.state.openId !== id || !this.deps.visible()) return;
      if (!this.hasActiveChanges(id)) {
        void this.fetchOne(id).finally(() => {
          if (!this.disposed && this.round === myRound) this.schedulePoll();
        });
      } else {
        this.schedulePoll();
      }
    }, this.pollMs());
  }

  private rememberValues(core: ListCore, snap: ThingSnapshot): void {
    core.knownValues.set(snap.rev, cloneValues(snap.values));
    if (core.knownValues.size > MAX_KNOWN_REVS) {
      const pinned = new Set<number>([core.server.rev]);
      for (const c of core.mine) {
        pinned.add(c.builtAtRev);
        if (c.sentBaseRev !== undefined) pinned.add(c.sentBaseRev);
      }
      const evictable = [...core.knownValues.keys()].filter((r) => !pinned.has(r)).sort((a, b) => a - b);
      if (evictable.length > 0) core.knownValues.delete(evictable[0]!);
    }
  }

  private acceptServerSnapshot(snap: ThingSnapshot, clearNotice: boolean): void {
    let core = this.cores.get(snap.thing);
    const prevRev = core?.server.rev ?? 0;
    if (!core) {
      core = { server: snap, knownValues: new Map(), mine: [], debounceCancel: null, senderPromise: null };
      this.cores.set(snap.thing, core);
    } else if (snap.rev < core.server.rev) {
      // Never go back to a lower rev than what the page already has. Its values are kept: a change that waits may still build on them.
      this.rememberValues(core, snap);
      return;
    } else {
      core.server = snap;
    }
    this.rememberValues(core, snap);
    this.reconcileUncertain(core, snap);
    // Re-evaluate previously blocked unsaved items whenever a newer rev arrives (e.g. step-forward restores a removed item).
    if (snap.rev > prevRev) {
      const blockedUnsaved = core.mine.filter((c) => c.status === 'unsaved' && c.blocked !== undefined);
      if (blockedUnsaved.length > 0) {
        const recheck = applyChanges(blockedUnsaved, snap.values, snap.rev);
        for (const c of blockedUnsaved) c.blocked = recheck.blocked.get(c.id);
      }
    }

    const openIds = this.state.openIds.includes(snap.thing) ? this.state.openIds : [...this.state.openIds, snap.thing];
    const ownBackRev = { ...this.state.ownBackRev };
    if (prevRev > 0 && prevRev !== snap.rev && ownBackRev[snap.thing] !== snap.rev) {
      delete ownBackRev[snap.thing];
    }
    const notices = { ...this.state.notices };
    if (clearNotice || notices[snap.thing] === 'load_failed' || notices[snap.thing] === 'lost') {
      delete notices[snap.thing];
    }
    this.syncDerived({ openIds, ownBackRev, notices });
  }

  /** Resolves uncertain changes in `core.mine` once a newer snapshot proves they really landed on the door. */
  private reconcileUncertain(core: ListCore, snap: ThingSnapshot): void {
    const uncertain = core.mine.filter((c) => c.status === 'unsaved' && c.reason === 'uncertain');
    if (uncertain.length === 0) return;

    const confirmedIds = new Set<number>();
    // Check uncertain step-backs strictly: ONLY confirmed if rev === baseRev + 1, by === 'him', and values match rev - 1!
    for (const c of uncertain) {
      if (c.kind !== 'back') continue;
      const baseRev = c.sentBaseRev ?? c.builtAtRev;
      if (snap.rev === baseRev + 1 && snap.by === 'him' && c.expectedBackValues && valuesEqual(snap.values, c.expectedBackValues)) {
        confirmedIds.add(c.id);
      }
    }
    // Check uncertain non-back edits grouped by their sentBaseRev.
    const groups = new Map<number, MyChange[]>();
    for (const c of uncertain) {
      if (c.kind === 'back') continue;
      const base = c.sentBaseRev ?? c.builtAtRev;
      const arr = groups.get(base) ?? [];
      arr.push(c);
      groups.set(base, arr);
    }
    for (const [baseRev, batch] of groups) {
      if (uncertainBatchConfirmed(batch, baseRev, core.knownValues.get(baseRev), snap)) {
        for (const c of batch) confirmedIds.add(c.id);
      }
    }
    if (confirmedIds.size > 0) {
      core.mine = core.mine.filter((c) => !confirmedIds.has(c.id));
    }
  }

  /** Fetches all open things (`GET /api/novie-tab/things`). */
  async fetchAll(): Promise<void> {
    if (this.disposed) return;
    if (this.fetchingAll) return this.fetchingAll;
    const myRound = this.round;
    const stale = () => this.disposed || this.round !== myRound;
    const run = (async () => {
      try {
        const res = await this.deps.fetch(`${BASE}/things`, { cache: 'no-store' });
        const body = await res.json().catch(() => null) as { things?: ThingSnapshot[]; code?: string } | null;
        if (stale()) return;
        if (!res.ok) {
          if (res.status === 423 || body?.code === 'locked') this.deps.onLocked?.();
          return;
        }
        const list = Array.isArray(body?.things) ? body.things.filter(isValidSnapshot) : [];
        const liveIds = new Set(list.map((t) => t.thing));
        for (const t of list) this.acceptServerSnapshot(t, false);
        // Close any previously open list missing from `things` UNLESS a change of his is currently under way.
        const gone = this.state.openIds.filter((id) => !liveIds.has(id) && !this.hasActiveChanges(id));
        for (const id of gone) this.markClosed(id);
        // Keep the server's order for live IDs, plus any active-change IDs waiting to finish.
        const openIds = [...list.map((t) => t.thing), ...this.state.openIds.filter((id) => !liveIds.has(id) && this.cores.has(id))];
        this.syncDerived({ openIds });
      } catch { /* transient network error; next status poll retries */ }
    })().finally(() => {
      if (!stale()) this.fetchingAll = null;
    });
    this.fetchingAll = run;
    return run;
  }

  /** Fetches a single thing (`GET /api/novie-tab/thing?thing=<id>`). */
  async fetchOne(thingId: string): Promise<void> {
    if (this.disposed || this.fetchingOne.has(thingId)) return;
    const myRound = this.round;
    const stale = () => this.disposed || this.round !== myRound;
    this.fetchingOne.add(thingId);
    const had = this.cores.has(thingId);
    if (!had) this.emit({ loading: { ...this.state.loading, [thingId]: true } });
    try {
      const res = await this.deps.fetch(`${BASE}/thing?thing=${encodeURIComponent(thingId)}`, { cache: 'no-store' });
      const body = await res.json().catch(() => null) as (ThingSnapshot & { code?: string }) | null;
      if (stale()) return;
      if (!res.ok) {
        const code = body?.code;
        if (res.status === 423 || code === 'locked') { this.deps.onLocked?.(); return; }
        if (code === 'not_found') { this.markClosed(thingId); return; }
        if (code === 'bad_thing') { this.setNotice(thingId, 'bad_thing'); return; }
        if (!had) this.setNotice(thingId, 'load_failed');
        return;
      }
      if (!isValidSnapshot(body)) {
        if (!had) this.setNotice(thingId, 'load_failed');
        return;
      }
      this.acceptServerSnapshot(body, false);
    } catch {
      if (!stale() && !had) this.setNotice(thingId, 'lost');
    } finally {
      if (!stale()) {
        this.fetchingOne.delete(thingId);
        if (this.state.loading[thingId]) {
          const next = { ...this.state.loading };
          delete next[thingId];
          this.emit({ loading: next });
        }
      }
    }
  }

  private markClosed(thingId: string): void {
    const core = this.cores.get(thingId);
    const title = core?.server.look.title ?? null;
    const wasOpen = this.state.openId === thingId;
    core?.debounceCancel?.();
    this.cores.delete(thingId);
    const notices = { ...this.state.notices }; delete notices[thingId];
    const ownBackRev = { ...this.state.ownBackRev }; delete ownBackRev[thingId];
    const openIds = this.state.openIds.filter((id) => id !== thingId);
    if (wasOpen) this.stopPoll();
    this.syncDerived({
      openIds,
      notices,
      ownBackRev,
      ...(wasOpen ? { openId: null, closedNotice: title ? { title } : null } : {}),
    });
  }

  private setNotice(thingId: string, kind: ThingNotice): void {
    this.emit({ notices: { ...this.state.notices, [thingId]: kind } });
  }

  setInput(thingId: string, partName: string, value: string): void {
    const forThing = this.state.inputs[thingId] ?? {};
    this.emit({ inputs: { ...this.state.inputs, [thingId]: { ...forThing, [partName]: value } } });
  }

  /** Restores rejected `add` text back into the input box in chronological order so his typed words are never lost. */
  private restoreInputs(thingId: string, added: MyChange[]): void {
    if (added.length === 0) return;
    const byPart = new Map<string, string[]>();
    for (const c of added) {
      const arr = byPart.get(c.part) ?? [];
      arr.push(c.text);
      byPart.set(c.part, arr);
    }
    const forThing = { ...(this.state.inputs[thingId] ?? {}) };
    for (const [part, texts] of byPart) {
      const cur = (forThing[part] ?? '').trim();
      const joined = texts.join(' ');
      forThing[part] = cur ? `${joined} ${cur}` : joined;
    }
    this.emit({ inputs: { ...this.state.inputs, [thingId]: forThing } });
  }

  /** Dismisses all unsaved conflict changes for `thingId` (never touches active queued/sending changes). */
  dismissConflict(thingId: string): void {
    const core = this.cores.get(thingId);
    if (!core) return;
    const next = core.mine.filter((c) => c.status !== 'unsaved');
    if (next.length === core.mine.length) return;
    core.mine = next;
    this.syncDerived();
  }

  /** Ticks or unticks one item at `index`, queuing a change after a short debounce pause. Never erases existing conflicts. */
  toggle(thingId: string, partName: string, index: number): void {
    const core = this.cores.get(thingId);
    if (!core) return;
    const active = this.activeChanges(core);
    const applied = applyChanges(active, core.server.values, core.server.rev);
    const list = applied.meta[partName];
    if (!list || index < 0 || index >= list.length) return;
    const target = list[index]!;
    const nextDone = !target.done;
    const change: MyChange = {
      id: ++this.nextChangeId,
      kind: nextDone ? 'tick' : 'untick',
      part: partName,
      text: target.text,
      builtAtRev: core.server.rev,
      ...(target.fromChangeId !== undefined
        ? { addedChangeId: target.fromChangeId }
        : {
            origBaseRev: core.server.rev,
            origIndex: target.serverIndex!,
            origBaseTexts: (core.server.values[partName] ?? []).map((it) => it.text),
          }),
      status: 'queued',
    };
    core.mine.push(change);
    const notices = { ...this.state.notices }; delete notices[thingId];
    this.syncDerived({ notices });
    this.scheduleSend(thingId, false);
  }

  /** Adds a new item at the end of `partName` and sends right away. Never erases existing conflicts. */
  addItem(thingId: string, partName: string, rawText: string): boolean {
    const core = this.cores.get(thingId);
    const text = cleanNewItemText(rawText);
    if (!core || !text) return false;
    const currentList = this.valuesFor(thingId)[partName] ?? [];
    if (currentList.length >= MAX_LIST_ITEMS) return false;
    const change: MyChange = {
      id: ++this.nextChangeId,
      kind: 'add',
      part: partName,
      text,
      builtAtRev: core.server.rev,
      status: 'queued',
    };
    core.mine.push(change);
    const forThing = { ...(this.state.inputs[thingId] ?? {}), [partName]: '' };
    const notices = { ...this.state.notices }; delete notices[thingId];
    this.syncDerived({
      inputs: { ...this.state.inputs, [thingId]: forThing },
      notices,
    });
    this.scheduleSend(thingId, true);
    return true;
  }

  /** Queues one step back in the same ordered line as ticks/adds so nothing overtakes. */
  async stepBack(thingId: string): Promise<void> {
    if (this.disposed) return;
    const core = this.cores.get(thingId);
    if (!core) return;
    // Do not stack a duplicate stepBack while one is already queued or in flight.
    if (core.mine.some((c) => c.kind === 'back' && (c.status === 'queued' || c.status === 'sending'))) {
      await core.senderPromise;
      return;
    }
    const hasEditsAhead = core.mine.some((c) => c.status === 'queued' || c.status === 'sending');
    if (!core.server.back && !hasEditsAhead) return;
    const change: MyChange = {
      id: ++this.nextChangeId,
      kind: 'back',
      part: '',
      text: '',
      builtAtRev: core.server.rev,
      expectedBackValues: core.knownValues.get(core.server.rev - 1),
      status: 'queued',
    };
    core.mine.push(change);
    const notices = { ...this.state.notices }; delete notices[thingId];
    this.syncDerived({ notices });
    await this.runSender(thingId);
  }

  /** Re-queues repeatable unsaved edits on top of the newest `server`. Never repeats a refused `stepBack`.
   *  Blocked items (missing / ambiguous / full) stay in `mine` as unsaved with their reason until he presses Dismiss. */
  repeatConflict(thingId: string): void {
    const core = this.cores.get(thingId);
    if (!core) return;
    const candidates = core.mine.filter((c) => c.status === 'unsaved' && c.kind !== 'back' && !c.blocked);
    if (candidates.length === 0) return;

    const applied = applyChanges(candidates, core.server.values, core.server.rev);
    const requeued: MyChange[] = [];
    for (const c of candidates) {
      const reason = applied.blocked.get(c.id);
      if (reason) {
        c.blocked = reason;
      } else {
        c.status = 'queued';
        c.builtAtRev = core.server.rev;
        c.reason = undefined;
        c.conflictBy = undefined;
        c.blocked = undefined;
        c.sentBaseRev = undefined;
        requeued.push(c);
      }
    }
    if (requeued.length > 0) {
      // Keep `mine` ordered: held unsaved first, then active sending/queued, then newly re-queued.
      const requeuedIds = new Set(requeued.map((c) => c.id));
      core.mine = [...core.mine.filter((c) => !requeuedIds.has(c.id)), ...requeued];
    }
    this.syncDerived();
    if (requeued.length > 0) this.scheduleSend(thingId, true);
  }

  private scheduleSend(thingId: string, immediate: boolean): void {
    const core = this.cores.get(thingId);
    if (!core) return;
    core.debounceCancel?.();
    core.debounceCancel = null;
    if (immediate) {
      void this.runSender(thingId);
      return;
    }
    const myRound = this.round;
    core.debounceCancel = this.deps.later(() => {
      if (this.disposed || this.round !== myRound) return;
      core.debounceCancel = null;
      void this.runSender(thingId);
    }, this.debounceMs());
  }

  /** The ONE sender per list: drains `'queued'` changes in strict order, waiting for each response before the next. */
  private runSender(thingId: string, keepalive = false): Promise<void> {
    const core = this.cores.get(thingId);
    if (!core) return Promise.resolve();
    core.debounceCancel?.();
    core.debounceCancel = null;
    if (core.senderPromise) return core.senderPromise;
    if (!this.hasQueued(thingId)) return Promise.resolve();

    const myRound = this.round;
    const stale = () => this.disposed || this.round !== myRound || this.cores.get(thingId) !== core;
    let running = true;

    const loop = (async () => {
      try {
        while (!stale()) {
        const firstIdx = core.mine.findIndex((c) => c.status === 'queued');
        if (firstIdx < 0) break;
        const first = core.mine[firstIdx]!;

        if (first.kind === 'back') {
          if (!core.server.back) {
            core.mine = core.mine.filter((c) => c.id !== first.id);
            this.syncDerived();
            continue;
          }
          const wasOwnBack = this.state.ownBackRev[thingId] === core.server.rev;
          const baseRev = first.builtAtRev;
          first.status = 'sending';
          first.sentBaseRev = baseRev;
          this.syncDerived();

          let stop = false;
          try {
            const res = await this.deps.fetch(`${BASE}/thing`, {
              method: 'POST',
              headers: { 'Content-Type': 'application/json' },
              body: JSON.stringify({ thing: thingId, base: baseRev, back: true }),
            });
            const body = await res.json().catch(() => null) as (ThingSnapshot & { changed?: boolean; code?: string }) | null;
            if (stale()) return;

            if (res.status === 409 && body?.changed === true && isValidSnapshot(body)) {
              this.markActiveUnsaved(core, 'changed', body.by, baseRev);
              this.acceptServerSnapshot(body, true);
              stop = true;
            } else if (!res.ok) {
              const code = body?.code;
              if (res.status === 423 || code === 'locked') { this.deps.onLocked?.(); return; }
              if (code === 'not_found') { this.markClosed(thingId); return; }
              if (code === 'bad_thing' || code === 'bad_request') {
                core.mine = core.mine.filter((c) => c.id !== first.id);
                this.markWaitingUnsaved(core, 'changed', baseRev, core.server.by);
                this.setNotice(thingId, 'bad_thing');
                this.syncDerived();
                void this.fetchOne(thingId);
                stop = true;
              } else {
                this.markActiveUnsaved(core, 'uncertain', undefined, baseRev);
                this.syncDerived();
                void this.fetchOne(thingId);
                stop = true;
              }
            } else if (isValidSnapshot(body)) {
              core.mine = core.mine.filter((c) => c.id !== first.id);
              const ownBackRev = { ...this.state.ownBackRev };
              if (wasOwnBack) delete ownBackRev[thingId]; else ownBackRev[thingId] = body.rev;
              this.emit({ ownBackRev });
              this.acceptServerSnapshot(body, true);
              // Advance builtAtRev of any changes queued while stepBack was in flight so they apply cleanly to the rewound rev.
              for (const rem of core.mine) {
                // Never back to an older version: he may have seen a newer one before this answer came.
                if (rem.status === 'queued' && rem.builtAtRev < body.rev) {
                  rem.builtAtRev = body.rev;
                  if (rem.kind === 'back') rem.expectedBackValues = core.knownValues.get(body.rev - 1);
                }
              }
            } else {
              // Malformed 200 body: treat as uncertain and ask `thing` again.
              this.markActiveUnsaved(core, 'uncertain', undefined, baseRev);
              this.syncDerived();
              void this.fetchOne(thingId);
              stop = true;
            }
          } catch {
            if (stale()) return;
            this.markActiveUnsaved(core, 'uncertain', undefined, baseRev);
            this.syncDerived();
            void this.fetchOne(thingId);
            stop = true;
          }
          if (stop) break;
          continue;
        }

        // Collect contiguous queued non-back changes built at the SAME rev (never mix builtAtRev or overtake stepBack).
        const baseRev = first.builtAtRev;
        const batch: MyChange[] = [];
        for (let i = firstIdx; i < core.mine.length; i += 1) {
          const c = core.mine[i]!;
          if (c.status !== 'queued' || c.kind === 'back' || c.builtAtRev !== baseRev) break;
          batch.push(c);
        }
        const baseValues = core.knownValues.get(baseRev) ?? core.server.values;
        const applied = applyChanges(batch, baseValues, baseRev);

        // Move any blocked changes (e.g., tick on an item just removed by stepBack) to unsaved with their reason.
        const sendable: MyChange[] = [];
        for (const c of batch) {
          const reason = applied.blocked.get(c.id);
          if (reason) {
            c.status = 'unsaved';
            c.reason = 'changed';
            c.conflictBy = core.server.by;
            c.blocked = reason;
            c.sentBaseRev = baseRev;
          } else {
            sendable.push(c);
          }
        }
        if (sendable.length === 0) {
          this.syncDerived();
          continue;
        }

        const changedParts: Record<string, ListItem[]> = {};
        for (const c of sendable) if (c.part && applied.values[c.part]) changedParts[c.part] = applied.values[c.part]!;
        if (Object.keys(changedParts).length === 0) {
          const ids = new Set(sendable.map((c) => c.id));
          core.mine = core.mine.filter((c) => !ids.has(c.id));
          this.syncDerived();
          continue;
        }

        for (const c of sendable) {
          c.status = 'sending';
          c.sentBaseRev = baseRev;
        }
        this.syncDerived();

        let stop = false;
        try {
          const res = await this.deps.fetch(`${BASE}/thing`, {
            method: 'POST',
            headers: { 'Content-Type': 'application/json' },
            body: JSON.stringify({ thing: thingId, base: baseRev, set: changedParts }),
            ...(keepalive ? { keepalive: true } : {}),
          });
          const body = await res.json().catch(() => null) as (ThingSnapshot & { changed?: boolean; code?: string }) | null;
          if (stale()) return;

          if (res.status === 409 && body?.changed === true && isValidSnapshot(body)) {
            this.markActiveUnsaved(core, 'changed', body.by, baseRev);
            this.acceptServerSnapshot(body, true);
            stop = true;
          } else if (!res.ok) {
            const code = body?.code;
            if (res.status === 423 || code === 'locked') { this.deps.onLocked?.(); return; }
            if (code === 'not_found') { this.markClosed(thingId); return; }
            if (code === 'bad_thing' || code === 'bad_request') {
              const adds = sendable.filter((c) => c.kind === 'add');
              const addIds = new Set(adds.map((c) => c.id));
              this.restoreInputs(thingId, adds);
              // Keep ticks on existing items as unsaved (named and repeatable); only drop rejected adds (and ticks on those dropped adds) back to the box.
              const dropIds = new Set<number>();
              for (const c of sendable) {
                if (c.kind === 'add' || (c.addedChangeId !== undefined && addIds.has(c.addedChangeId))) {
                  dropIds.add(c.id);
                } else {
                  c.status = 'unsaved';
                  c.reason = 'changed';
                  c.conflictBy = core.server.by;
                  c.sentBaseRev = baseRev;
                }
              }
              for (const c of core.mine) {
                if (c.status === 'queued' && c.addedChangeId !== undefined && addIds.has(c.addedChangeId)) {
                  dropIds.add(c.id);
                }
              }
              core.mine = core.mine.filter((c) => !dropIds.has(c.id));
              this.markWaitingUnsaved(core, 'changed', baseRev, core.server.by);
              this.setNotice(thingId, 'bad_thing');
              this.syncDerived();
              void this.fetchOne(thingId);
              stop = true;
            } else {
              this.markActiveUnsaved(core, 'uncertain', undefined, baseRev);
              this.syncDerived();
              void this.fetchOne(thingId);
              stop = true;
            }
          } else if (isValidSnapshot(body)) {
            const matched = partsMatch(body.values, changedParts);
            const sentIds = new Set(sendable.map((c) => c.id));
            // If an `add` just saved, promote any queued tick referencing its change id to its confirmed server index.
            if (matched) {
              for (const rem of core.mine) {
                if (rem.status !== 'queued') continue;
                if (rem.addedChangeId !== undefined && applied.addedAt.has(rem.addedChangeId)) {
                  const placed = applied.addedAt.get(rem.addedChangeId)!;
                  rem.addedChangeId = undefined;
                  rem.origBaseRev = body.rev;
                  rem.origIndex = placed.index;
                  rem.origBaseTexts = (body.values[placed.part] ?? []).map((it) => it.text);
                } else if ((rem.kind === 'tick' || rem.kind === 'untick') && rem.addedChangeId === undefined && rem.origBaseRev === baseRev) {
                  rem.origBaseRev = body.rev;
                  rem.origBaseTexts = (body.values[rem.part] ?? []).map((it) => it.text);
                }
              }
            }
            core.mine = core.mine.filter((c) => !sentIds.has(c.id));
            const ownBackRev = { ...this.state.ownBackRev };
            delete ownBackRev[thingId];
            this.emit({ ownBackRev });
            this.acceptServerSnapshot(body, true);

            if (matched) {
              for (const rem of core.mine) {
                // Never back to an older version: he may have seen a newer one before this answer came.
                if (rem.status === 'queued' && rem.builtAtRev < body.rev) {
                  rem.builtAtRev = body.rev;
                  if (rem.kind === 'back') rem.expectedBackValues = core.knownValues.get(body.rev - 1);
                }
              }
            } else {
              // 200 OK diverged from what was sent: do NOT blindly flush queued edits onto it.
              this.markWaitingUnsaved(core, 'changed', baseRev, body.by);
              this.syncDerived();
              stop = true;
            }
          } else {
            // Malformed 200 body: treat identically to broken line.
            this.markActiveUnsaved(core, 'uncertain', undefined, baseRev);
            this.syncDerived();
            void this.fetchOne(thingId);
            stop = true;
          }
        } catch {
          if (stale()) return;
          this.markActiveUnsaved(core, 'uncertain', undefined, baseRev);
          this.syncDerived();
          void this.fetchOne(thingId);
          stop = true;
        }
          if (stop) break;
        }
      } finally {
        running = false;
        if (!stale()) {
          core.senderPromise = null;
          this.syncDerived();
          // If a brand-new edit was queued right as this sender exited, drain it immediately.
          if (this.hasQueued(thingId)) void this.runSender(thingId);
        }
      }
    })();

    if (running && !stale()) {
      core.senderPromise = loop;
      this.syncDerived();
    }
    return loop;
  }

  /** Marks all `'sending'` and `'queued'` changes in `core.mine` as `'unsaved'` (preserving their exact order). */
  private markActiveUnsaved(core: ListCore, reason: 'changed' | 'uncertain', conflictBy: 'him' | 'her' | undefined, baseRev: number): void {
    for (const c of core.mine) {
      if (c.status === 'sending' || c.status === 'queued') {
        c.status = 'unsaved';
        c.reason = reason;
        c.conflictBy = conflictBy;
        c.sentBaseRev = baseRev;
      }
    }
  }

  /** Marks only `'queued'` changes waiting behind a finished batch as `'unsaved'`. */
  private markWaitingUnsaved(core: ListCore, reason: 'changed' | 'uncertain', baseRev: number, conflictBy?: 'him' | 'her'): void {
    for (const c of core.mine) {
      if (c.status === 'queued') {
        c.status = 'unsaved';
        c.reason = reason;
        c.conflictBy = conflictBy;
        c.sentBaseRev = baseRev;
      }
    }
  }
}

// ── Shared active store for the current account (so Rail, PhoneMenu and NovieChat stay in sync) ──

let active: { userId: string; store: NovieThingsStore } | null = null;
const activeListeners = new Set<() => void>();
const notifyActive = () => { for (const fn of [...activeListeners]) fn(); };

const visListener = () => { active?.store.onVisibilityChange(); };
const pageHideListener = () => { active?.store.flushAll(true); };
let visBound = false;

export function novieThingsOf(userId: string, onLocked?: () => void): NovieThingsStore {
  if (active?.userId !== userId) {
    active?.store.dispose();
    active = { userId, store: new NovieThingsStore({ ...realDeps, onLocked }) };
    if (!visBound && typeof document !== 'undefined') {
      document.addEventListener('visibilitychange', visListener);
      if (typeof window !== 'undefined') window.addEventListener('pagehide', pageHideListener);
      visBound = true;
    }
    notifyActive();
  }
  return active.store;
}

export function clearActiveNovieThings(): void {
  active?.store.clear();
}

export function useNovieThings(store: NovieThingsStore): NovieThingsState {
  return useSyncExternalStore(store.subscribe, store.snapshot, store.snapshot);
}

/** Subscribes to whichever NovieThingsStore is active (for Rail & PhoneMenu). */
export function useActiveNovieThings(): { store: NovieThingsStore | null; state: NovieThingsState } {
  const store = useSyncExternalStore(
    (cb) => { activeListeners.add(cb); return () => { activeListeners.delete(cb); }; },
    () => active?.store ?? null,
    () => null,
  );
  const state = useSyncExternalStore(
    (cb) => (store ? store.subscribe(cb) : () => {}),
    () => (store ? store.snapshot() : EMPTY),
    () => EMPTY,
  );
  return { store, state };
}
