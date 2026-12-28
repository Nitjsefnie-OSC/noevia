// "Add this device" to Novie (server: rs/bins/noevia-server/src/novie_tab/key.rs, docs/novie-tab.md): the new device's side, the side of one that opens her
// already, and the list of what opens her. It belongs to the talk (novie-tab.ts), which hands it the way to the server and what `status` says.
//
// The number is on the new device's screen and in this object, nowhere else, and goes with the page. The device that opens her never gets it from the server: he types it.
import { deviceName } from '../lib/device-name';
import type { Code } from './novie-tab';

export interface Asking { ask: string; name: string | null; until: string }
/** `ask`, `name` and `at` are null for a key that was set by hand on her machine. */
export interface Held { ask: string | null; name: string | null; at: string | null; noted: boolean }
export interface Keys { most: number; list: Held[] }
/** Why something didn't work. `minutes`: when it can be tried again; `left`: how often the number may still be tried. */
export interface KeyWhy { code: Code; minutes: number; left: number | null }
/** This device asks to open her. `refused`: it ended before its time was over. */
export type Mine = { how: 'making' } | { how: 'waiting'; ask: string; number: string; ends: number } | { how: 'added' } | { how: 'refused' } | { how: 'over' };

export interface KeysState {
  /** Her door can add this device. */
  can: boolean;
  mine: Mine | null;
  mineWhy: KeyWhy | null;
  /** Null: an older door, or nobody knows. Then nothing of this is offered. */
  keys: Keys | null;
  /** The new device that asks now, on one that opens her. */
  asking: Asking | null;
  /** The number as far as he has typed it, for this one device: the card can move between the page and an open list. */
  typed: string;
  busy: boolean;
  why: KeyWhy | null;
  /** The list is open. */
  listed: boolean;
}

export interface KeyDeps {
  ask: <T>(body: Record<string, unknown>, keepalive?: boolean) => Promise<T>;
  status: () => Promise<{ unlocked: boolean; keys?: unknown }>;
  /** One touch of a passkey that opens her. */
  touch: (begin: () => Promise<{ challenge_id: string; options: unknown }>) => Promise<{ challenge_id: string; credential: unknown }>;
  /** Makes a passkey on this device. */
  make: (options: unknown) => Promise<unknown>;
  name: () => string;
  now: () => number;
  /** The server's clock. */
  clock: () => number;
  later: (fn: () => void, ms: number) => () => void;
  visible: () => boolean;
  /** The unlock is over. */
  locked: () => void;
  changed: () => void;
  /** This device begins to ask: why unlocking came to nothing before is no news any more. */
  begins: () => void;
}

const LOOK_MS = 2000;
const FIVE_MINUTES = 300_000;
const START: KeysState = { can: false, mine: null, mineWhy: null, keys: null, asking: null, typed: '', busy: false, why: null, listed: false };

const text = (v: unknown): string | null => (typeof v === 'string' && v.trim() ? v : null);
function keysOf(raw: unknown): { keys: Keys; asking: Asking | null } | null {
  const r = raw as { most?: unknown; asking?: Record<string, unknown> | null; list?: unknown } | null | undefined;
  if (!r || !Array.isArray(r.list)) return null;
  const ask = text(r.asking?.ask), until = text(r.asking?.until);
  return {
    keys: { most: Number(r.most) || 0, list: (r.list as Record<string, unknown>[]).map((k) => ({ ask: text(k?.ask), name: text(k?.name), at: text(k?.at), noted: k?.noted !== false })) },
    asking: ask && until ? { ask, until, name: text(r.asking?.name) } : null,
  };
}
/** What this device calls itself on the other one's card: "Edge, Windows". Only for him to tell his devices apart. An iPad that says it is a Mac has a screen to touch. */
export function thisDevice(): string {
  const { app, system, mayBeIpad } = deviceName(navigator.userAgent);
  return [app === 'noevia' ? 'Noevia' : app, mayBeIpad && navigator.maxTouchPoints > 1 ? 'iPad' : system].filter(Boolean).join(', ');
}
/** Only what the server checks. A public key that the browser also names stays here. */
function madeOf(credential: unknown): unknown {
  const c = credential as { id: string; rawId: string; type: string; response: { clientDataJSON: string; attestationObject: string } };
  return { id: c.id, rawId: c.rawId, type: c.type, response: { clientDataJSON: c.response.clientDataJSON, attestationObject: c.response.attestationObject } };
}

export class NovieKeys {
  private state = START;
  private readonly listeners = new Set<() => void>();
  private closed = false;
  private stop: (() => void) | null = null;
  /** Which attempt of this device counts: what comes back for an earlier one is nothing any more. */
  private turn = 0;
  /** Requests he has answered here, and notices he has read: an older `status` must not bring them back. */
  private readonly done = new Set<string>();
  private readonly read = new Set<string>();
  private lookedAt = 0;

  constructor(private readonly deps: KeyDeps) {}

  subscribe = (fn: () => void): (() => void) => { this.listeners.add(fn); return () => { this.listeners.delete(fn); }; };
  snapshot = (): KeysState => this.state;
  private set(next: Partial<KeysState>): void {
    if (this.closed) return;
    this.state = { ...this.state, ...next };
    this.deps.changed();
    for (const fn of [...this.listeners]) fn();
  }
  private whyOf(e: unknown): KeyWhy {
    const r = e as { code?: unknown; retryAfter?: number | null; left?: number | null } | null;
    return { code: typeof r?.code === 'string' ? r.code as Code : 'lost', minutes: r?.retryAfter ? Math.max(1, Math.ceil(r.retryAfter / 60)) : 0, left: r?.left ?? null };
  }
  /** Whether he still has to read that a key was added. */
  news(): Held[] { return this.state.keys?.list.filter((k) => !k.noted) ?? []; }

  close(): void { this.closed = true; this.end(); this.state = START; }
  /** The talk is locked: what is known of her keys goes with it. This device's own request stays. */
  locked(): void { if (this.state.keys || this.state.asking || this.state.why || this.state.listed) this.set({ keys: null, asking: null, typed: '', why: null, busy: false, listed: false }); }

  // ── This device is new ────────────────────────────────────────────────────────────────────

  /** Asks once whether her door can do this. An older one can't, and then there is no button. */
  async look(): Promise<void> {
    if (this.state.can || this.closed) return;
    try { const { can } = await this.deps.ask<{ can?: boolean }>({ step: 'can' }); if (can === true) this.set({ can: true }); } catch { /* nobody knows: nothing is offered */ }
  }

  async add(): Promise<void> {
    const how = this.state.mine?.how;
    if (how === 'making' || how === 'waiting' || this.closed) return;
    this.end();
    const turn = this.turn, late = () => this.closed || this.turn !== turn;
    this.deps.begins();
    this.set({ mine: { how: 'making' }, mineWhy: null });
    try {
      const { options, token } = await this.deps.ask<{ options: unknown; token: string }>({ step: 'make' });
      if (late()) return;
      let made: unknown;
      try { made = madeOf(await this.deps.make(options)); } catch (e) {
        const name = (e as { name?: string } | null)?.name;
        throw { code: name === 'NotAllowedError' || name === 'AbortError' ? 'cancelled' : 'no_passkey' };
      }
      if (late()) return;
      const asked = await this.deps.ask<{ ask: string; number: string; until: string }>({ step: 'ask', token, credential: made, name: this.deps.name().slice(0, 40) });
      if (late()) { void this.deps.ask({ step: 'drop', ask: asked.ask }).catch(() => undefined); return; }
      const left = Date.parse(asked.until) - this.deps.clock();
      this.set({ mine: { how: 'waiting', ask: asked.ask, number: asked.number, ends: this.deps.now() + Math.min(Math.max(Number.isNaN(left) ? 0 : left, 0), FIVE_MINUTES) } });
      if (typeof window !== 'undefined') window.addEventListener('pagehide', this.gone);
      this.again(turn);
    } catch (e) {
      if (!late()) this.set({ mine: null, mineWhy: this.whyOf(e) });
    }
  }
  private again(turn: number): void {
    this.stop = this.deps.later(() => { void this.wait(turn); }, LOOK_MS);
  }
  /** What became of it, every two seconds while the page is in view. */
  private async wait(turn: number): Promise<void> {
    const mine = this.state.mine;
    if (this.closed || this.turn !== turn || mine?.how !== 'waiting') return;
    if (this.deps.visible()) {
      const state = await this.deps.ask<{ state?: string }>({ step: 'wait', ask: mine.ask }).then((x) => x.state, () => null);
      if (this.closed || this.turn !== turn) return;
      const now = this.deps.now();
      // Nobody answers, and by now it is over in any case.
      if (state === 'added' || state === 'over' || (state === null && now > mine.ends + LOOK_MS)) {
        this.end();
        this.set({ mine: { how: state === 'added' ? 'added' : now < mine.ends - LOOK_MS ? 'refused' : 'over' } });
        return;
      }
    }
    this.again(turn);
  }
  private readonly gone = (): void => {
    const { mine } = this.state;
    if (mine?.how === 'waiting') void this.deps.ask({ step: 'drop', ask: mine.ask }, true).catch(() => undefined);
  };
  /** No more looking. What is still on its way no longer counts. */
  private end(): void {
    this.turn += 1;
    this.stop?.();
    this.stop = null;
    if (typeof window !== 'undefined') window.removeEventListener('pagehide', this.gone);
  }
  /** He doesn't want to any more, or has read how it ended. */
  leave(): void {
    this.gone();
    this.end();
    this.set({ mine: null, mineWhy: null });
  }

  // ── This device opens her ─────────────────────────────────────────────────────────────────

  /** What `status` says, with an unlock. */
  told(raw: unknown): void {
    this.lookedAt = this.deps.now();
    if (this.state.mine || this.state.mineWhy) this.leave(); // it is open: this device needs nothing more
    const said = keysOf(raw);
    if (!said) { if (this.state.keys) this.set({ keys: null, asking: null, typed: '', why: null, busy: false, listed: false }); return; }
    const asking = said.asking && !this.done.has(said.asking.ask) ? said.asking : null, was = this.state.asking;
    const keys = { ...said.keys, list: said.keys.list.map((k) => (k.ask && this.read.has(k.ask) ? { ...k, noted: true } : k)) };
    const same = was?.ask === asking?.ask;
    if (same && this.state.keys && JSON.stringify([keys, asking]) === JSON.stringify([this.state.keys, was])) return;
    // It ran out, or he said no on another device: said once. Another one is another question, with nothing left over from the last.
    const ended = was && !asking && !keys.list.some((k) => k.ask === was.ask) ? { code: 'not_found' as Code, minutes: 0, left: null } : null;
    this.set({ keys, asking, ...(same ? {} : { typed: '', busy: false, why: asking || was ? ended : this.state.why }) });
  }
  /** Looks whether a device asks, when nothing else has looked for a while: while she answers, sleeps or is away. */
  async glance(every: number): Promise<void> {
    if (!this.state.keys || this.closed || !this.deps.visible() || this.deps.now() - this.lookedAt < every) return;
    this.lookedAt = this.deps.now();
    await this.now();
  }
  private async now(): Promise<void> {
    try { const s = await this.deps.status(); if (s.unlocked && !this.closed) this.told(s.keys); } catch { /* the next look says it */ }
  }

  type(typed: string): void { if (this.state.asking) this.set({ typed: typed.replace(/[^0-9 ]/g, '') }); }
  /** "Add this device": the number as he typed it, then one touch. */
  async confirm(typed = this.state.typed): Promise<void> {
    const asking = this.state.asking, number = typed.replace(/\s/g, '');
    if (!asking || this.state.busy) return;
    if (!/^[0-9]{6}$/.test(number)) { this.set({ why: { code: 'wrong_number', minutes: 0, left: null } }); return; }
    const { ask } = asking;
    this.set({ busy: true, why: null });
    try {
      const touch = await this.deps.touch(() => this.deps.ask({ step: 'begin', ask, number }));
      if (this.state.asking?.ask !== ask) return; // another one asks by now: his touch was for that device
      await this.deps.ask({ step: 'answer', ask, ...touch });
      this.over(ask, null);
      await this.now();
    } catch (e) {
      const why = this.whyOf(e);
      if (why.code === 'lost') await this.now(); // it may have been added all the same: the list says so
      this.failed(ask, why);
    }
  }
  /** "No, that isn't me": one press, no touch. */
  async refuse(): Promise<void> {
    const ask = this.state.asking?.ask;
    if (!ask) return;
    this.set({ busy: true, why: null });
    try { await this.deps.ask({ step: 'refuse', ask }); this.over(ask, null); } catch (e) { this.failed(ask, this.whyOf(e)); }
  }
  private over(ask: string, why: KeyWhy | null): void {
    this.done.add(ask);
    if (this.state.asking?.ask === ask) this.set({ asking: null, typed: '', busy: false, why });
  }
  private failed(ask: string, why: KeyWhy): void {
    if (why.code === 'locked') { this.set({ busy: false }); this.deps.locked(); return; }
    // The request is gone, whichever of them it was.
    if (why.code === 'too_many' || why.code === 'not_found' || why.code === 'keys_full' || why.code === 'key_known') { this.over(ask, why); return; }
    // A wrong number goes away, so that the next one is typed anew.
    if (this.state.asking?.ask === ask) this.set({ busy: false, why, ...(why.code === 'wrong_number' ? { typed: '' } : {}) });
  }
  /** He has read how it ended. */
  leaveCard(): void { this.set({ why: null }); }

  /** He has read that keys were added. Her door keeps it, for all his devices. */
  async noted(): Promise<void> {
    const asks = this.news().flatMap((k) => (k.ask ? [k.ask] : []));
    for (const ask of asks) this.read.add(ask);
    const { keys } = this.state;
    if (keys) this.set({ keys: { ...keys, list: keys.list.map((k) => (k.ask && this.read.has(k.ask) ? { ...k, noted: true } : k)) } });
    // What didn't arrive is there again with the next look.
    await Promise.all(asks.map((ask) => this.deps.ask({ step: 'noted', ask }).catch(() => { this.read.delete(ask); })));
  }
  show = (listed = true): void => { if (!listed || this.state.keys) this.set({ listed }); };
}
