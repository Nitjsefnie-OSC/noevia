// Live things shared between him and Novie (server: rs/bins/noevia-server/src/novie_tab/things.rs, FORMAT.md section 15).
//
// Everything lives in memory for the current account and browser tab and is wiped on lock, sign-out or account switch.
// Every request carries a round number so answers from before a lock/clear are always dropped. Queued edits pin the
// exact `base` rev they were built from so a newer version of hers can never be silently overwritten.
import { useSyncExternalStore } from 'react';
import { apiFetch } from '../../shared/api';

const BASE = '/api/novie-tab';
const DEBOUNCE_MS = 250;
const POLL_MS = 2000;
const MAX_LIST_ITEMS = 200;
const MAX_ITEM_TEXT = 200;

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
  baseRev: number;
  baseValues: Record<string, ListItem[]>;
  ops: PendingOp[];
  /** True when duplicate item texts made repeating automatically ambiguous. */
  ambiguous?: boolean;
}

export type ThingNotice = 'bad_thing' | 'load_failed' | 'lost';

export interface NovieThingsState {
  openId: string | null;
  openIds: string[];
  items: Record<string, ThingSnapshot>;
  loading: Record<string, boolean>;
  saving: Record<string, boolean>;
  /** Optimistic values while edits are queued or in flight. */
  draftValues: Record<string, Record<string, ListItem[]>>;
  /** Input draft per thingId -> partName, preserved across background refreshes. */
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
  draftValues: {},
  inputs: {},
  ownBackRev: {},
  conflicts: {},
  notices: {},
  closedNotice: null,
};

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

/** True when `actual` holds every changed part in `expected` item-for-item. */
const partsMatch = (actual: Record<string, ListItem[]>, expected: Record<string, ListItem[]>): boolean =>
  Object.entries(expected).every(([k, list]) => listsEqual(actual[k], list));

/** Safely resolves which item index a tick/untick op refers to in `curList` without guessing among shifted duplicates. */
function resolveTickIndex(op: PendingOp, baseList: ListItem[], curList: ListItem[]): number | 'ambiguous' | 'missing' {
  const curMatches: number[] = [];
  for (let i = 0; i < curList.length; i += 1) if (curList[i]!.text === op.text) curMatches.push(i);
  if (curMatches.length === 0) return 'missing';
  const baseMatches = baseList.filter((it) => it.text === op.text).length;
  if (baseMatches === 1 && curMatches.length === 1) return curMatches[0]!;
  // With duplicate texts, repeating is safe ONLY if the prefix through op.index kept identical texts in place.
  if (op.index !== undefined && op.index < baseList.length && op.index < curList.length) {
    let prefixSame = true;
    for (let i = 0; i <= op.index; i += 1) {
      if (baseList[i]!.text !== curList[i]!.text) { prefixSame = false; break; }
    }
    if (prefixSame) return op.index;
  }
  return 'ambiguous';
}

/** True when every op in an uncertain conflict is already reflected in a newer server snapshot. */
function opsAlreadyInSnapshot(conflict: ThingConflict, snap: ThingSnapshot): boolean {
  if (snap.rev <= conflict.baseRev) return false;
  if (conflict.ops.length === 1 && conflict.ops[0]?.kind === 'back') return snap.by === 'him';
  const addedCounts = new Map<string, number>();
  for (const op of conflict.ops) {
    const baseList = conflict.baseValues[op.part] ?? [];
    const curList = snap.values[op.part];
    if (!curList) return false;
    if (op.kind === 'add') {
      const key = `${op.part}\0${op.text}`;
      addedCounts.set(key, (addedCounts.get(key) ?? 0) + 1);
    } else if (op.kind === 'tick' || op.kind === 'untick') {
      const idx = resolveTickIndex(op, baseList, curList);
      if (typeof idx !== 'number') return false;
      if (curList[idx]!.done !== (op.kind === 'tick')) return false;
    }
  }
  for (const [key, needAdd] of addedCounts) {
    const [part, text] = key.split('\0') as [string, string];
    const before = (conflict.baseValues[part] ?? []).filter((it) => it.text === text).length;
    const now = (snap.values[part] ?? []).filter((it) => it.text === text).length;
    if (now < before + needAdd) return false;
  }
  return true;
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

/** Parses `status.things` (`undefined` when the field is absent on older doors or before any thing). */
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

/** Validates single-line plain text for adding a list item (matching Section 15). */
export function cleanNewItemText(raw: string): string | null {
  const text = raw.trim();
  if (!text || [...text].length > MAX_ITEM_TEXT) return null;
  if (/[\x00-\x1f\x7f\u202a-\u202e\u2066-\u2069]/.test(text)) return null;
  return text;
}

interface PendingQueue {
  /** The exact rev from which `values` were derived (pinned on first edit; never bumped by a concurrent snapshot). */
  base: number;
  baseValues: Record<string, ListItem[]>;
  ops: PendingOp[];
  values: Record<string, ListItem[]>;
  timer: (() => void) | null;
}

type FlushOutcome = 'saved' | 'noop' | 'conflict' | 'error' | 'closed' | 'locked';

export class NovieThingsStore {
  private state: NovieThingsState = EMPTY;
  private readonly listeners = new Set<() => void>();
  private readonly pending = new Map<string, PendingQueue>();
  private readonly inFlight = new Set<string>();
  private readonly fetchingOne = new Set<string>();
  private fetchingAll: Promise<void> | null = null;
  private pollCancel: (() => void) | null = null;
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

  private debounceMs(): number { return this.deps.debounceMs ?? DEBOUNCE_MS; }
  private pollMs(): number { return this.deps.pollMs ?? POLL_MS; }

  /** Current effective values for rendering (optimistic draft if editing, else server truth). */
  valuesFor(thingId: string): Record<string, ListItem[]> {
    return this.state.draftValues[thingId] ?? this.state.items[thingId]?.values ?? {};
  }

  /** Clears all cached things, bumps the round, and cancels all timers (called on lock, sign-out, or account switch). */
  clear(): void {
    this.round += 1;
    this.stopPoll();
    for (const q of this.pending.values()) q.timer?.();
    this.pending.clear();
    this.inFlight.clear();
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

  /** Syncs open things against `status.things` from the normal status poll (no new timer when closed). */
  syncStatus(revs: ThingRev[] | undefined): void {
    if (this.disposed) return;
    if (revs === undefined) {
      // If lists were previously open and `status.things` disappeared, close them so stale rows never linger.
      if (this.state.openIds.length > 0) {
        for (const id of [...this.state.openIds]) this.markClosed(id);
      }
      return;
    }
    const liveIds = new Set(revs.map((r) => r.thing));
    const gone = this.state.openIds.filter((id) => !liveIds.has(id));
    for (const id of gone) this.markClosed(id);
    if (revs.length === 0) return;
    const missing = revs.some((r) => !this.state.items[r.thing]);
    if (missing) {
      void this.fetchAll();
      return;
    }
    for (const r of revs) {
      const cur = this.state.items[r.thing];
      if (cur && r.rev > cur.rev && !this.inFlight.has(r.thing) && !this.pending.has(r.thing)) {
        void this.fetchOne(r.thing);
      }
    }
  }

  /** Called when a reply or history carries thing refs so counts and rail populate promptly. */
  noteRefs(refs: ThingRef[] | undefined): void {
    if (this.disposed || !refs?.length) return;
    if (refs.some((r) => !this.state.items[r.thing])) void this.fetchAll();
  }

  /** Opens a thing beside the chat (wide) or as a sheet (phone) and starts the 2 s refresh while visible. */
  openThing(thingId: string): void {
    if (this.disposed) return;
    if (this.state.openId && this.state.openId !== thingId && this.pending.has(this.state.openId)) {
      void this.flush(this.state.openId);
    }
    this.emit({ openId: thingId, closedNotice: null });
    void this.fetchOne(thingId);
    this.schedulePoll();
  }

  /** Closes the currently open thing, flushing any pending debounced edit immediately and stopping the 2 s refresh. */
  closeThing(): void {
    const id = this.state.openId;
    if (id && this.pending.has(id)) void this.flush(id);
    this.stopPoll();
    if (id !== null) this.emit({ openId: null });
  }

  /** Flushes all pending debounced edits immediately (called on hide, close, or pagehide). */
  flushAll(keepalive = false): void {
    if (this.disposed) return;
    for (const id of [...this.pending.keys()]) void this.flush(id, keepalive);
  }

  dismissClosedNotice(): void {
    if (this.state.closedNotice) this.emit({ closedNotice: null });
  }

  /** Called on browser visibilitychange: flushes pending edits and stops polling on hide; resumes when visible. */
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
    if (!this.inFlight.has(id) && !this.pending.has(id)) void this.fetchOne(id);
    this.schedulePoll();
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
      if (!this.inFlight.has(id) && !this.pending.has(id)) {
        void this.fetchOne(id).finally(() => {
          if (!this.disposed && this.round === myRound) this.schedulePoll();
        });
      } else {
        this.schedulePoll();
      }
    }, this.pollMs());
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
        const list = Array.isArray(body?.things) ? body.things : [];
        const items: Record<string, ThingSnapshot> = {};
        const openIds: string[] = [];
        const conflicts = { ...this.state.conflicts };
        for (const t of list) {
          openIds.push(t.thing);
          const prev = this.state.items[t.thing];
          // Never go back to a lower rev than what the page already has.
          const kept = prev && t.rev < prev.rev ? prev : t;
          items[t.thing] = kept;
          const c = conflicts[t.thing];
          if (c?.kind === 'uncertain' && opsAlreadyInSnapshot(c, kept)) delete conflicts[t.thing];
        }
        const openId = this.state.openId;
        const closed = openId && !items[openId] ? this.state.items[openId]?.look.title ?? null : null;
        this.emit({
          openIds,
          items,
          conflicts,
          ...(closed ? { openId: null, closedNotice: { title: closed } } : {}),
        });
        if (closed) this.stopPoll();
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
    const had = !!this.state.items[thingId];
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
      if (!body || typeof body.thing !== 'string') {
        if (!had) this.setNotice(thingId, 'load_failed');
        return;
      }
      this.applyServerSnapshot(body, false);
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

  private applyServerSnapshot(snap: ThingSnapshot, clearNotice: boolean): void {
    const prev = this.state.items[snap.thing];
    // Never overwrite a newer rev with an older answer.
    if (prev && snap.rev < prev.rev) return;
    const openIds = this.state.openIds.includes(snap.thing) ? this.state.openIds : [...this.state.openIds, snap.thing];
    const ownBackRev = { ...this.state.ownBackRev };
    if (prev && prev.rev !== snap.rev && ownBackRev[snap.thing] !== snap.rev) {
      delete ownBackRev[snap.thing];
    }
    const notices = { ...this.state.notices };
    if (clearNotice || notices[snap.thing] === 'load_failed' || notices[snap.thing] === 'lost') {
      delete notices[snap.thing];
    }
    const conflicts = { ...this.state.conflicts };
    const existingConflict = conflicts[snap.thing];
    if (existingConflict?.kind === 'uncertain' && opsAlreadyInSnapshot(existingConflict, snap)) {
      delete conflicts[snap.thing];
      delete notices[snap.thing];
    }
    this.emit({
      openIds,
      items: { ...this.state.items, [snap.thing]: snap },
      ownBackRev,
      notices,
      conflicts,
    });
  }

  private markClosed(thingId: string): void {
    const prev = this.state.items[thingId];
    const wasOpen = this.state.openId === thingId;
    const q = this.pending.get(thingId);
    if (q) { q.timer?.(); this.pending.delete(thingId); }
    const items = { ...this.state.items }; delete items[thingId];
    const draftValues = { ...this.state.draftValues }; delete draftValues[thingId];
    const conflicts = { ...this.state.conflicts }; delete conflicts[thingId];
    const notices = { ...this.state.notices }; delete notices[thingId];
    const ownBackRev = { ...this.state.ownBackRev }; delete ownBackRev[thingId];
    const openIds = this.state.openIds.filter((id) => id !== thingId);
    if (wasOpen) this.stopPoll();
    this.emit({
      openIds,
      items,
      draftValues,
      conflicts,
      notices,
      ownBackRev,
      ...(wasOpen ? { openId: null, closedNotice: prev ? { title: prev.look.title } : null } : {}),
    });
  }

  private setNotice(thingId: string, kind: ThingNotice): void {
    this.emit({ notices: { ...this.state.notices, [thingId]: kind } });
  }

  setInput(thingId: string, partName: string, value: string): void {
    const forThing = this.state.inputs[thingId] ?? {};
    this.emit({ inputs: { ...this.state.inputs, [thingId]: { ...forThing, [partName]: value } } });
  }

  dismissConflict(thingId: string): void {
    if (!this.state.conflicts[thingId]) return;
    const conflicts = { ...this.state.conflicts };
    delete conflicts[thingId];
    this.emit({ conflicts });
  }

  /** Ticks or unticks one item at `index`, queuing `thing-set` after a short pause. */
  toggle(thingId: string, partName: string, index: number): void {
    const snap = this.state.items[thingId];
    if (!snap) return;
    const currentValues = this.valuesFor(thingId);
    const list = currentValues[partName];
    if (!list || index < 0 || index >= list.length) return;
    const item = list[index]!;
    const nextDone = !item.done;
    const nextList = list.map((it, i) => (i === index ? { text: it.text, done: nextDone } : it));
    const nextValues = { ...currentValues, [partName]: nextList };
    this.queueEdit(thingId, snap, currentValues, nextValues, { part: partName, kind: nextDone ? 'tick' : 'untick', text: item.text, index }, false);
  }

  /** Adds a new item at the end of `partName` and flushes right away. */
  addItem(thingId: string, partName: string, rawText: string): boolean {
    const snap = this.state.items[thingId];
    const text = cleanNewItemText(rawText);
    if (!snap || !text) return false;
    const currentValues = this.valuesFor(thingId);
    const list = currentValues[partName] ?? [];
    if (list.length >= MAX_LIST_ITEMS) return false;
    const nextList = [...list, { text, done: false }];
    const nextValues = { ...currentValues, [partName]: nextList };
    this.setInput(thingId, partName, '');
    this.queueEdit(thingId, snap, currentValues, nextValues, { part: partName, kind: 'add', text }, true);
    return true;
  }

  private queueEdit(
    thingId: string,
    snap: ThingSnapshot,
    beforeValues: Record<string, ListItem[]>,
    nextValues: Record<string, ListItem[]>,
    op: PendingOp,
    immediate: boolean,
  ): void {
    let q = this.pending.get(thingId);
    if (!q) {
      // Pin the base rev and starting values from the moment the first edit in this batch was made.
      q = { base: snap.rev, baseValues: cloneValues(beforeValues), ops: [], values: nextValues, timer: null };
      this.pending.set(thingId, q);
    }
    q.ops.push(op);
    q.values = nextValues;
    q.timer?.();
    q.timer = null;

    const conflicts = { ...this.state.conflicts }; delete conflicts[thingId];
    const notices = { ...this.state.notices }; delete notices[thingId];
    this.emit({
      draftValues: { ...this.state.draftValues, [thingId]: nextValues },
      conflicts,
      notices,
    });

    if (immediate) {
      if (!this.inFlight.has(thingId)) void this.flush(thingId);
    } else {
      const myRound = this.round;
      q.timer = this.deps.later(() => {
        if (this.disposed || this.round !== myRound) return;
        if (q) q.timer = null;
        if (!this.inFlight.has(thingId)) void this.flush(thingId);
      }, this.debounceMs());
    }
  }

  /** Consumes any waiting edits queued while a request was in flight, returning them in order. */
  private takeWaiting(thingId: string): PendingQueue | null {
    const waiting = this.pending.get(thingId) ?? null;
    if (waiting) {
      waiting.timer?.();
      this.pending.delete(thingId);
    }
    return waiting;
  }

  /** Sends queued edits as `POST /api/novie-tab/thing` (`thing-set`). */
  async flush(thingId: string, keepalive = false): Promise<FlushOutcome> {
    if (this.disposed || this.inFlight.has(thingId)) return 'noop';
    const q = this.pending.get(thingId);
    if (!q) return 'noop';
    q.timer?.();
    this.pending.delete(thingId);
    const myRound = this.round;
    const stale = () => this.disposed || this.round !== myRound;

    const sentOps = q.ops;
    const sentValues = q.values;
    const sentBase = q.base;
    const sentBaseValues = q.baseValues;
    const changedParts: Record<string, ListItem[]> = {};
    for (const op of sentOps) if (op.part && sentValues[op.part]) changedParts[op.part] = sentValues[op.part]!;
    if (!Object.keys(changedParts).length) return 'noop';

    this.inFlight.add(thingId);
    this.emit({ saving: { ...this.state.saving, [thingId]: true } });
    let outcome: FlushOutcome = 'error';
    let allowNextFlush = false;
    try {
      const res = await this.deps.fetch(`${BASE}/thing`, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ thing: thingId, base: sentBase, set: changedParts }),
        ...(keepalive ? { keepalive: true } : {}),
      });
      const body = await res.json().catch(() => null) as (ThingSnapshot & { changed?: boolean; code?: string }) | null;
      if (stale()) return 'locked';
      if (res.status === 409 && body?.changed === true) {
        // Novie changed it concurrently: merge any edits queued during flight into one ordered conflict; do NOT flush them.
        const waiting = this.takeWaiting(thingId);
        const allOps = [...sentOps, ...(waiting?.ops ?? [])];
        this.clearDraft(thingId);
        this.applyServerSnapshot(body, true);
        this.emit({
          conflicts: {
            ...this.state.conflicts,
            [thingId]: { kind: 'changed', baseRev: sentBase, baseValues: sentBaseValues, ops: allOps },
          },
        });
        outcome = 'conflict';
        return outcome;
      }
      if (!res.ok) {
        const code = body?.code;
        if (res.status === 423 || code === 'locked') { this.deps.onLocked?.(); outcome = 'locked'; return outcome; }
        if (code === 'not_found') { this.markClosed(thingId); outcome = 'closed'; return outcome; }
        const waiting = this.takeWaiting(thingId);
        const allOps = [...sentOps, ...(waiting?.ops ?? [])];
        this.clearDraft(thingId);
        if (code === 'bad_thing') {
          this.setNotice(thingId, 'bad_thing');
          void this.fetchOne(thingId);
        } else {
          // Unknown fault: keep his words as uncertain and refetch to verify whether the door saved them.
          this.emit({
            conflicts: {
              ...this.state.conflicts,
              [thingId]: { kind: 'uncertain', baseRev: sentBase, baseValues: sentBaseValues, ops: allOps },
            },
          });
          void this.fetchOne(thingId);
        }
        outcome = 'error';
        return outcome;
      }
      if (body && typeof body.thing === 'string') {
        const waiting = this.pending.get(thingId);
        if (waiting) {
          // Only proceed with queued edits on the new rev if the saved snapshot matches exactly what was sent.
          if (partsMatch(body.values, changedParts)) {
            waiting.base = body.rev;
            waiting.baseValues = cloneValues(body.values);
            allowNextFlush = true;
          } else {
            this.takeWaiting(thingId);
            this.clearDraft(thingId);
            this.emit({
              conflicts: {
                ...this.state.conflicts,
                [thingId]: { kind: 'changed', baseRev: sentBase, baseValues: cloneValues(sentValues), ops: waiting.ops },
              },
            });
          }
        } else {
          this.clearDraft(thingId);
        }
        const ownBackRev = { ...this.state.ownBackRev };
        delete ownBackRev[thingId];
        this.emit({ ownBackRev });
        this.applyServerSnapshot(body, true);
        outcome = 'saved';
        return outcome;
      }
      return outcome;
    } catch {
      if (stale()) return 'locked';
      // Line broke: keep his words as uncertain with "Make it again" and ask `thing` again.
      const waiting = this.takeWaiting(thingId);
      const allOps = [...sentOps, ...(waiting?.ops ?? [])];
      this.clearDraft(thingId);
      this.emit({
        conflicts: {
          ...this.state.conflicts,
          [thingId]: { kind: 'uncertain', baseRev: sentBase, baseValues: sentBaseValues, ops: allOps },
        },
      });
      void this.fetchOne(thingId);
      outcome = 'error';
      return outcome;
    } finally {
      if (!stale()) {
        this.inFlight.delete(thingId);
        const saving = { ...this.state.saving };
        delete saving[thingId];
        this.emit({ saving });
        if (allowNextFlush && this.pending.has(thingId)) void this.flush(thingId);
      }
    }
  }

  /** One step back (`POST /api/novie-tab/thing` with `back: true`). */
  async stepBack(thingId: string): Promise<void> {
    if (this.disposed || this.inFlight.has(thingId)) return;
    const myRound = this.round;
    const stale = () => this.disposed || this.round !== myRound;
    if (this.pending.has(thingId)) {
      const outcome = await this.flush(thingId);
      // Only proceed to step back if the queued edit actually saved; never step back over hers or an error.
      if (stale() || (outcome !== 'saved' && outcome !== 'noop')) return;
    }
    const snap = this.state.items[thingId];
    if (!snap || !snap.back) return;
    const wasOwnBack = this.state.ownBackRev[thingId] === snap.rev;
    const baseRev = snap.rev;
    const baseValues = cloneValues(snap.values);
    const conflicts = { ...this.state.conflicts }; delete conflicts[thingId];
    const notices = { ...this.state.notices }; delete notices[thingId];
    this.inFlight.add(thingId);
    this.emit({ saving: { ...this.state.saving, [thingId]: true }, conflicts, notices });
    try {
      const res = await this.deps.fetch(`${BASE}/thing`, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ thing: thingId, base: baseRev, back: true }),
      });
      const body = await res.json().catch(() => null) as (ThingSnapshot & { changed?: boolean; code?: string }) | null;
      if (stale()) return;
      if (res.status === 409 && body?.changed === true) {
        this.applyServerSnapshot(body, true);
        this.emit({
          conflicts: {
            ...this.state.conflicts,
            [thingId]: { kind: 'changed', baseRev, baseValues, ops: [{ part: '', kind: 'back', text: '' }] },
          },
        });
        return;
      }
      if (!res.ok) {
        const code = body?.code;
        if (res.status === 423 || code === 'locked') { this.deps.onLocked?.(); return; }
        if (code === 'not_found') { this.markClosed(thingId); return; }
        if (code === 'bad_thing') {
          this.setNotice(thingId, 'bad_thing');
          void this.fetchOne(thingId);
        } else {
          this.emit({
            conflicts: {
              ...this.state.conflicts,
              [thingId]: { kind: 'uncertain', baseRev, baseValues, ops: [{ part: '', kind: 'back', text: '' }] },
            },
          });
          void this.fetchOne(thingId);
        }
        return;
      }
      if (body && typeof body.thing === 'string') {
        const ownBackRev = { ...this.state.ownBackRev };
        if (wasOwnBack) delete ownBackRev[thingId]; else ownBackRev[thingId] = body.rev;
        this.emit({ ownBackRev });
        this.applyServerSnapshot(body, true);
      }
    } catch {
      if (stale()) return;
      this.emit({
        conflicts: {
          ...this.state.conflicts,
          [thingId]: { kind: 'uncertain', baseRev, baseValues, ops: [{ part: '', kind: 'back', text: '' }] },
        },
      });
      void this.fetchOne(thingId);
    } finally {
      if (!stale()) {
        this.inFlight.delete(thingId);
        const saving = { ...this.state.saving };
        delete saving[thingId];
        this.emit({ saving });
      }
    }
  }

  /** Re-applies his unsaved conflict change on top of the newest version, refusing ambiguous duplicate targets. */
  repeatConflict(thingId: string): void {
    const conflict = this.state.conflicts[thingId];
    const snap = this.state.items[thingId];
    if (!conflict || !snap || conflict.ambiguous) return;
    if (conflict.ops.length === 1 && conflict.ops[0]?.kind === 'back') {
      this.dismissConflict(thingId);
      void this.stepBack(thingId);
      return;
    }
    const nextValues = cloneValues(snap.values);
    const reapplied: PendingOp[] = [];
    for (const op of conflict.ops) {
      const list = nextValues[op.part];
      const baseList = conflict.baseValues[op.part] ?? [];
      if (!list) continue;
      if (op.kind === 'add') {
        if (list.length < MAX_LIST_ITEMS) {
          list.push({ text: op.text, done: false });
          reapplied.push(op);
        }
      } else if (op.kind === 'tick' || op.kind === 'untick') {
        const target = resolveTickIndex(op, baseList, list);
        if (target === 'ambiguous') {
          this.emit({ conflicts: { ...this.state.conflicts, [thingId]: { ...conflict, ambiguous: true } } });
          return;
        }
        if (target === 'missing') continue;
        list[target] = { text: list[target]!.text, done: op.kind === 'tick' };
        reapplied.push({ ...op, index: target });
      }
    }
    this.dismissConflict(thingId);
    if (!reapplied.length) return;
    let q = this.pending.get(thingId);
    if (!q) {
      q = { base: snap.rev, baseValues: cloneValues(snap.values), ops: [], values: nextValues, timer: null };
      this.pending.set(thingId, q);
    }
    q.ops.push(...reapplied);
    q.values = nextValues;
    this.emit({ draftValues: { ...this.state.draftValues, [thingId]: nextValues } });
    if (!this.inFlight.has(thingId)) void this.flush(thingId);
  }

  private clearDraft(thingId: string): void {
    if (!this.state.draftValues[thingId]) return;
    const draftValues = { ...this.state.draftValues };
    delete draftValues[thingId];
    this.emit({ draftValues });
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
