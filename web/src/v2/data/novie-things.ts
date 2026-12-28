// Live things shared between him and Novie (server: rs/bins/noevia-server/src/novie_tab/things.rs, FORMAT.md section 15).
//
// Everything lives in memory for the current account and browser tab and is wiped on lock, sign-out or account switch.
// While a thing is open and this tab is visible, the store refreshes it every 2 s so Novie's changes show right away;
// when nothing is open no timer runs and `status.things` from the normal status poll keeps the open list fresh.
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
  ops: PendingOp[];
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
  if (raw === undefined) return undefined;
  if (!Array.isArray(raw)) return undefined;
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
  ops: PendingOp[];
  values: Record<string, ListItem[]>;
  timer: (() => void) | null;
}

export class NovieThingsStore {
  private state: NovieThingsState = EMPTY;
  private readonly listeners = new Set<() => void>();
  private readonly pending = new Map<string, PendingQueue>();
  private readonly inFlight = new Set<string>();
  private readonly fetchingOne = new Set<string>();
  private fetchingAll: Promise<void> | null = null;
  private pollCancel: (() => void) | null = null;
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

  /** Clears all cached things and cancels all timers (called on lock, sign-out, or account switch). */
  clear(): void {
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
    if (this.disposed || revs === undefined) return;
    const liveIds = new Set(revs.map((r) => r.thing));
    // Detect things closed by Novie since the last status poll.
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
    this.emit({ openId: thingId, closedNotice: null });
    void this.fetchOne(thingId);
    this.schedulePoll();
  }

  /** Closes the currently open thing and immediately stops the 2 s refresh. */
  closeThing(): void {
    this.stopPoll();
    if (this.state.openId !== null) this.emit({ openId: null });
  }

  dismissClosedNotice(): void {
    if (this.state.closedNotice) this.emit({ closedNotice: null });
  }

  /** Called on browser visibilitychange: stops polling when hidden, resumes when visible with an open thing. */
  onVisibilityChange(): void {
    if (this.disposed) return;
    if (!this.deps.visible() || !this.state.openId) {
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
    this.pollCancel = this.deps.later(() => {
      this.pollCancel = null;
      if (this.disposed || this.state.openId !== id || !this.deps.visible()) return;
      if (!this.inFlight.has(id) && !this.pending.has(id)) {
        void this.fetchOne(id).finally(() => this.schedulePoll());
      } else {
        this.schedulePoll();
      }
    }, this.pollMs());
  }

  /** Fetches all open things (`GET /api/novie-tab/things`). */
  async fetchAll(): Promise<void> {
    if (this.disposed) return;
    if (this.fetchingAll) return this.fetchingAll;
    const run = (async () => {
      try {
        const res = await this.deps.fetch(`${BASE}/things`, { cache: 'no-store' });
        const body = await res.json().catch(() => null) as { things?: ThingSnapshot[]; code?: string } | null;
        if (this.disposed) return;
        if (!res.ok) {
          if (res.status === 423 || body?.code === 'locked') this.deps.onLocked?.();
          return;
        }
        const list = Array.isArray(body?.things) ? body.things : [];
        const items: Record<string, ThingSnapshot> = {};
        const openIds: string[] = [];
        for (const t of list) {
          openIds.push(t.thing);
          items[t.thing] = t;
        }
        const openId = this.state.openId;
        const closed = openId && !items[openId] ? this.state.items[openId]?.look.title ?? null : null;
        this.emit({
          openIds,
          items,
          ...(closed ? { openId: null, closedNotice: { title: closed } } : {}),
        });
        if (closed) this.stopPoll();
      } catch { /* transient network error; next status poll retries */ }
    })().finally(() => { this.fetchingAll = null; });
    this.fetchingAll = run;
    return run;
  }

  /** Fetches a single thing (`GET /api/novie-tab/thing?thing=<id>`). */
  async fetchOne(thingId: string): Promise<void> {
    if (this.disposed || this.fetchingOne.has(thingId)) return;
    this.fetchingOne.add(thingId);
    const had = !!this.state.items[thingId];
    if (!had) this.emit({ loading: { ...this.state.loading, [thingId]: true } });
    try {
      const res = await this.deps.fetch(`${BASE}/thing?thing=${encodeURIComponent(thingId)}`, { cache: 'no-store' });
      const body = await res.json().catch(() => null) as (ThingSnapshot & { code?: string }) | null;
      if (this.disposed) return;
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
      if (!had) this.setNotice(thingId, 'lost');
    } finally {
      this.fetchingOne.delete(thingId);
      if (this.state.loading[thingId]) {
        const next = { ...this.state.loading };
        delete next[thingId];
        this.emit({ loading: next });
      }
    }
  }

  private applyServerSnapshot(snap: ThingSnapshot, clearNotice: boolean): void {
    const prev = this.state.items[snap.thing];
    const openIds = this.state.openIds.includes(snap.thing) ? this.state.openIds : [...this.state.openIds, snap.thing];
    const ownBackRev = { ...this.state.ownBackRev };
    if (prev && prev.rev !== snap.rev && ownBackRev[snap.thing] !== snap.rev) {
      delete ownBackRev[snap.thing];
    }
    const notices = { ...this.state.notices };
    if (clearNotice || notices[snap.thing] === 'load_failed' || notices[snap.thing] === 'lost') {
      delete notices[snap.thing];
    }
    this.emit({
      openIds,
      items: { ...this.state.items, [snap.thing]: snap },
      ownBackRev,
      notices,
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
    this.queueEdit(thingId, nextValues, { part: partName, kind: nextDone ? 'tick' : 'untick', text: item.text, index }, false);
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
    this.queueEdit(thingId, nextValues, { part: partName, kind: 'add', text }, true);
    return true;
  }

  private queueEdit(thingId: string, nextValues: Record<string, ListItem[]>, op: PendingOp, immediate: boolean): void {
    let q = this.pending.get(thingId);
    if (!q) { q = { ops: [], values: nextValues, timer: null }; this.pending.set(thingId, q); }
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
      q.timer = this.deps.later(() => {
        if (q) q.timer = null;
        if (!this.inFlight.has(thingId)) void this.flush(thingId);
      }, this.debounceMs());
    }
  }

  /** Sends queued edits as `POST /api/novie-tab/thing` (`thing-set`). */
  async flush(thingId: string): Promise<void> {
    if (this.disposed || this.inFlight.has(thingId)) return;
    const q = this.pending.get(thingId);
    const snap = this.state.items[thingId];
    if (!q || !snap) return;
    q.timer?.();
    this.pending.delete(thingId);
    const sentOps = q.ops;
    const sentValues = q.values;
    const base = snap.rev;
    const changedParts: Record<string, ListItem[]> = {};
    for (const op of sentOps) if (op.part && sentValues[op.part]) changedParts[op.part] = sentValues[op.part]!;
    if (!Object.keys(changedParts).length) return;

    this.inFlight.add(thingId);
    this.emit({ saving: { ...this.state.saving, [thingId]: true } });
    try {
      const res = await this.deps.fetch(`${BASE}/thing`, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ thing: thingId, base, set: changedParts }),
      });
      const body = await res.json().catch(() => null) as (ThingSnapshot & { changed?: boolean; code?: string }) | null;
      if (this.disposed) return;
      if (res.status === 409 && body?.changed === true) {
        // Novie changed it concurrently: show newest version, keep his unsaved change to repeat.
        this.clearDraft(thingId);
        this.applyServerSnapshot(body, true);
        this.emit({ conflicts: { ...this.state.conflicts, [thingId]: { ops: sentOps } } });
        return;
      }
      if (!res.ok) {
        const code = body?.code;
        if (res.status === 423 || code === 'locked') { this.deps.onLocked?.(); return; }
        if (code === 'not_found') { this.markClosed(thingId); return; }
        this.clearDraft(thingId);
        if (code === 'bad_thing') {
          this.setNotice(thingId, 'bad_thing');
          void this.fetchOne(thingId);
        } else {
          this.setNotice(thingId, 'lost');
        }
        return;
      }
      if (body && typeof body.thing === 'string') {
        if (!this.pending.has(thingId)) this.clearDraft(thingId);
        const ownBackRev = { ...this.state.ownBackRev };
        delete ownBackRev[thingId];
        this.emit({ ownBackRev });
        this.applyServerSnapshot(body, true);
      }
    } catch {
      this.clearDraft(thingId);
      this.setNotice(thingId, 'lost');
    } finally {
      this.inFlight.delete(thingId);
      const saving = { ...this.state.saving };
      delete saving[thingId];
      this.emit({ saving });
      if (this.pending.has(thingId)) void this.flush(thingId);
    }
  }

  /** One step back (`POST /api/novie-tab/thing` with `back: true`). */
  async stepBack(thingId: string): Promise<void> {
    if (this.disposed || this.inFlight.has(thingId)) return;
    if (this.pending.has(thingId)) await this.flush(thingId);
    const snap = this.state.items[thingId];
    if (!snap || !snap.back) return;
    const wasOwnBack = this.state.ownBackRev[thingId] === snap.rev;
    const conflicts = { ...this.state.conflicts }; delete conflicts[thingId];
    const notices = { ...this.state.notices }; delete notices[thingId];
    this.inFlight.add(thingId);
    this.emit({ saving: { ...this.state.saving, [thingId]: true }, conflicts, notices });
    try {
      const res = await this.deps.fetch(`${BASE}/thing`, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ thing: thingId, base: snap.rev, back: true }),
      });
      const body = await res.json().catch(() => null) as (ThingSnapshot & { changed?: boolean; code?: string }) | null;
      if (this.disposed) return;
      if (res.status === 409 && body?.changed === true) {
        this.applyServerSnapshot(body, true);
        this.emit({ conflicts: { ...this.state.conflicts, [thingId]: { ops: [{ part: '', kind: 'back', text: '' }] } } });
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
          this.setNotice(thingId, 'lost');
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
      this.setNotice(thingId, 'lost');
    } finally {
      this.inFlight.delete(thingId);
      const saving = { ...this.state.saving };
      delete saving[thingId];
      this.emit({ saving });
    }
  }

  /** Re-applies his unsaved conflict change on top of the newest version. */
  repeatConflict(thingId: string): void {
    const conflict = this.state.conflicts[thingId];
    const snap = this.state.items[thingId];
    if (!conflict || !snap) return;
    this.dismissConflict(thingId);
    if (conflict.ops.length === 1 && conflict.ops[0]?.kind === 'back') {
      void this.stepBack(thingId);
      return;
    }
    const nextValues: Record<string, ListItem[]> = {};
    for (const [k, v] of Object.entries(snap.values)) nextValues[k] = v.map((it) => ({ ...it }));
    const reapplied: PendingOp[] = [];
    for (const op of conflict.ops) {
      const list = nextValues[op.part];
      if (!list) continue;
      if (op.kind === 'add') {
        if (list.length < MAX_LIST_ITEMS) {
          list.push({ text: op.text, done: false });
          reapplied.push(op);
        }
      } else if (op.kind === 'tick' || op.kind === 'untick') {
        const target = op.index !== undefined && list[op.index]?.text === op.text
          ? op.index
          : list.findIndex((it) => it.text === op.text);
        if (target >= 0) {
          list[target] = { text: list[target]!.text, done: op.kind === 'tick' };
          reapplied.push({ ...op, index: target });
        }
      }
    }
    if (!reapplied.length) return;
    let q = this.pending.get(thingId);
    if (!q) { q = { ops: [], values: nextValues, timer: null }; this.pending.set(thingId, q); }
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
let visBound = false;

export function novieThingsOf(userId: string, onLocked?: () => void): NovieThingsStore {
  if (active?.userId !== userId) {
    active?.store.dispose();
    active = { userId, store: new NovieThingsStore({ ...realDeps, onLocked }) };
    if (!visBound && typeof document !== 'undefined') {
      document.addEventListener('visibilitychange', visListener);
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
