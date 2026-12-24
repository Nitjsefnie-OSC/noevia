// The Agents tab as a chat with Novie: what the page knows and does (server: rs/bins/noevia-server/src/novie_tab.rs, docs/novie-tab.md).
//
// Everything said here lives in this object, in this tab's memory, and is gone with a reload: no localStorage, no draft store, no title, no
// notification, no line in the console. The one thing written down is that he has read the sentence about the passkey (HEARD).
//
// She does not need this page: when the phone sleeps or the page is left, she goes on. Coming back asks `status` and, once nothing runs any more,
// `history`. A message whose fate is not known goes back into the box under the same id, so sending it again can never say it twice.
//
// Everything that is found out by asking goes through `refresh`. Only the newest asking counts, and none that began before he pressed Send: an older answer
// must not wipe out what he has just said. There is one wait for the next asking at a time (`again`).
import { useEffect, useMemo, useSyncExternalStore } from 'react';
import { apiFetch } from '../../shared/api';
import { safeLocal } from '../../shared/safe-storage';
import type { Heard, HearWhy } from './hearing';
import { registerNovieClearer } from './streaming-state';
import { tellHer } from './novie-mood';
import { stillOpening, takeOpening } from '../shell/novie-opening';

const BASE = '/api/novie-tab';
export const FIVE_MINUTES = 300_000;
/** The door says something every 15 s. */
export const QUIET_MS = 60_000;
/**
 * When his passkey is asked for: 'opening' (by itself, once, right after the app was loaded: shell/novie-opening.ts; everywhere else the button) or 'press' (only
 * the button). This one line decides. The limits are Security's (Dec 24, 2026); "Allow once" never asks by itself.
 */
export type Asks = 'press' | 'opening';
export const UNLOCK_ASKS: Asks = 'opening';
/** After a No nothing asks by itself for an hour, a reload included. */
const NO = 'noevia.v2.novieTab.no.';
const AN_HOUR = 3_600_000;
/** A browser that wants a press first refuses at once. Nobody says no that fast. */
const AT_ONCE = 1000;
/** How long to wait before asking again: while nothing gets through, and while she is not there. */
const RETRY_MS = [2000, 5000, 10_000, 30_000] as const;
const AWAY_MS = 30_000;
/** How often she is asked how she is while nothing else asks. The menus forget what is older (novie-mood.ts). */
const LOOK_MS = 120_000;
/** How often the page looks for an answer that she keeps (an hour), or may still give (about four minutes). */
const LOOKS = { kept: 120, away: 12 } as const;
const HEARD = 'noevia.v2.novieTab.heard.';
/** Two minutes of sound are 4 MB, and a phone on the road is slow. The server itself waits 20 seconds at most for the words. */
const HEAR_MS = 120_000;
const HEAR_WHY: Record<string, HearWhy> = { too_long: 'too_long', bad_request: 'broken', busy: 'busy', no_room: 'no_room', broken: 'broken' };
const PAGE = 50;

/** Why something did not work: the server's codes, `lost` for a line that broke or never came up, `cancelled` for a passkey window that was closed, `not_now` for one that was not opened. */
export type Code = 'bad_request' | 'too_large' | 'locked' | 'touch_refused' | 'challenge_over' | 'not_found' | 'approval_over' | 'already_sent' | 'too_many'
  | 'away' | 'door_failed' | 'lost' | 'update' | 'cancelled' | 'no_passkey' | 'not_now';
export type Mood = 'awake' | 'answering' | 'asleep' | 'away';
/** Why an answer of hers failed. `kept`: she has the message and answers later, so it is never to be sent again; the page makes `back` of it once she is there
 *  again, and `silent` when nothing has come for an hour. `away`: she may have it and still answer; `gone` is what becomes of that when nothing has come. */
export type Failed = 'kept' | 'back' | 'silent' | 'away' | 'gone' | 'model' | 'too_long' | 'door' | 'failed';
export type Outcome = 'once' | 'deny' | 'expired' | 'stopped';

export interface Card { run: string; request: string; generation: number; command: string; reason: string; choices: ('once' | 'deny')[]; expires: string }
export type Line =
  | { kind: 'said'; id: string; who: 'him' | 'novie'; at: string; text: string; cut: boolean; pictures: number; result?: 'completed' | 'stopped' | 'failed'; why?: Failed }
  | { kind: 'answered'; id: string; outcome: Outcome };
type Said = Extract<Line, { kind: 'said' }>;
export interface Live { run: string | null; text: string; aside: string; tool: string | null; asleepUntil: string | null; /** Whether she had started on it, so she goes on rather than begins when she wakes. null: found again, and nobody says. */ began: boolean | null; stopping: boolean; /** Read from her line; otherwise found again and asked after. */ attached: boolean; /** The connection is gone; she is asked after as soon as it is back. */ lost: boolean }

export interface NovieState {
  at: 'checking' | 'locked' | 'open' | 'unreachable';
  why: Code | null;
  mood: Mood;
  wakes: string | null;
  lines: Line[];
  older: string | null;
  loadingOlder: boolean;
  live: Live | null;
  /** The message he sent last, so that the page goes to it once and not to an old one that is found again. */
  sent: string | null;
  card: Card | null;
  /** When the card ends, on this device's clock. */
  cardEnds: number;
  cardBusy: boolean;
  cardWhy: Code | null;
  unlocking: boolean;
  unlockWhy: Code | null;
  /** What he has typed and not sent, or what came back. */
  draft: string;
  /** Why the last message or press did not go through. `came back`: his text is in the box again. */
  note: { code: Code; cameBack: boolean; retryAfter: number | null } | null;
}

export interface Deps {
  fetch: (path: string, init?: RequestInit) => Promise<Response>;
  /** Opens the passkey window. */
  touch: (options: unknown) => Promise<unknown>;
  uuid: () => string;
  now: () => number;
  later: (fn: () => void, ms: number) => () => void;
  visible: () => boolean;
  /** The moment right after loading: `take` is true once, `still` as long as it lasts, in view and with the focus. */
  opening: { take: () => boolean; still: () => boolean };
}

const realDeps: Deps = {
  fetch: (path, init) => apiFetch(path, init),
  touch: async (options) => (await import('@simplewebauthn/browser')).startAuthentication({ optionsJSON: options as never }),
  uuid: () => crypto.randomUUID(),
  now: () => Date.now(),
  later: (fn, ms) => { const timer = setTimeout(fn, ms); return () => clearTimeout(timer); },
  visible: () => typeof document === 'undefined' || document.visibilityState === 'visible',
  opening: { take: takeOpening, still: stillOpening },
};

class Refused extends Error {
  constructor(readonly code: Code, readonly retryAfter: number | null = null) { super(code); }
}

const CODES = new Set<string>(['bad_request', 'too_large', 'locked', 'touch_refused', 'challenge_over', 'not_found', 'approval_over', 'already_sent', 'too_many', 'away', 'door_failed', 'lost', 'update']);
const refusedBy = (body: unknown): Refused => {
  const b = (body ?? {}) as { code?: unknown; retry_after?: unknown };
  return new Refused(typeof b.code === 'string' && CODES.has(b.code) ? b.code as Code : 'door_failed', typeof b.retry_after === 'number' ? b.retry_after : null);
};
const codeOf = (e: unknown): Refused => (e instanceof Refused ? e : new Refused('lost'));

/** A message of his whose answer failed. `looks`: how often this page still looks for the answer. */
interface Owed { mine: Said; line: Said; since: number; looks: number; kept: boolean }

interface Unsent { userId: string; draft: string; kept: { id: string; text: string } | null }

const START: NovieState = {
  at: 'checking', why: null, mood: 'awake', wakes: null, lines: [], older: null, loadingOlder: false, live: null, sent: null, card: null, cardEnds: 0, cardBusy: false, cardWhy: null,
  unlocking: false, unlockWhy: null, draft: '', note: null,
};
const newLive = (over: Partial<Live> = {}): Live => ({ run: null, text: '', aside: '', tool: null, asleepUntil: null, began: false, stopping: false, attached: true, lost: false, ...over });

/** The events of a stream as the ordinary chat's are framed: `data: {...}` and an empty line. */
export function* framesOf(buffer: { text: string }): Generator<Record<string, unknown>> {
  for (let at = buffer.text.indexOf('\n\n'); at !== -1; at = buffer.text.indexOf('\n\n')) {
    const frame = buffer.text.slice(0, at);
    buffer.text = buffer.text.slice(at + 2);
    const line = frame.split('\n').find((l) => l.startsWith('data: '));
    if (line) yield JSON.parse(line.slice(6)) as Record<string, unknown>;
  }
}

export class NovieTab {
  private state: NovieState = START;
  private readonly listeners = new Set<() => void>();
  private closed = false;
  /** A message that may or may not have reached her. The same words keep the same id. */
  private kept: { id: string; text: string } | null = null;
  private stream: AbortController | null = null;
  private lastHeard = 0;
  /** Not known whether she has it. `back`: it stands in the box again meanwhile. */
  private unknown: { id: string; text: string; back: boolean } | null = null;
  /** Something may have been said that this page has not seen. */
  private gap = false;
  /** Every asking has a number; an older one no longer speaks. */
  private turn = 0;
  private asking = false;
  private waiting: (() => void) | null = null;
  private owed: Owed[] = [];
  private polls = 0;
  private fails = 0;
  /** The server's clock minus this device's. */
  private skew = 0;
  private readonly answered = new Set<string>();
  private stopping: Promise<boolean> | null = null;
  /** Her door itself said "not unlocked", and no question of hers waits. */
  private onlyLocked = false;

  constructor(readonly userId: string, private readonly deps: Deps = realDeps, unsent: Unsent | null = null, readonly asks: Asks = UNLOCK_ASKS) {
    if (unsent) { this.kept = unsent.kept; this.state = { ...START, draft: unsent.draft }; }
  }

  /** What he wrote and she does not have: the box, and a message that was on its way. */
  unsent(): Unsent | null {
    const { draft, lines } = this.state;
    const kept = this.kept;
    // Still among the lines: it was being sent, so it isn't in the box.
    const words = kept && lines.some((l) => l.id === kept.id) ? (draft.trim() ? `${kept.text}\n\n${draft}` : kept.text) : draft;
    return words.trim() ? { userId: this.userId, draft: words, kept } : null;
  }

  subscribe = (fn: () => void): (() => void) => { this.listeners.add(fn); return () => { this.listeners.delete(fn); }; };
  snapshot = (): NovieState => this.state;
  private set(next: Partial<NovieState>): void {
    if (this.closed) return;
    this.state = { ...this.state, ...next };
    this.tell();
    for (const fn of [...this.listeners]) fn();
  }
  /** What the menus may know: only what is really known. */
  private tell(): void {
    const { at, mood, live, card } = this.state;
    const running = at === 'open' && !!live?.run;
    if (this.closed) { tellHer(null); return; }
    tellHer({ at, mood: at !== 'open' || mood === 'away' ? null : mood === 'asleep' ? 'asleep' : 'awake', running, working: running && !live?.asleepUntil && !live?.lost && !card, asleepOver: running && !!live?.asleepUntil, stop: this.stopHer });
  }
  private readonly stopHer = (): Promise<boolean> => this.stop();

  /** Forgets everything and reads no further (another account, a sign-out). She goes on by herself. */
  close(): void { this.closed = true; this.stream?.abort(); this.waiting?.(); this.state = START; this.kept = null; this.unknown = null; this.owed = []; this.tell(); }

  private async ask<T>(method: 'GET' | 'POST', path: string, body?: unknown): Promise<T> {
    if (this.closed) throw new Refused('lost');
    let res: Response;
    try {
      res = await this.deps.fetch(BASE + path, method === 'GET' ? { cache: 'no-store' } : { method, headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) });
    } catch { throw new Refused('lost'); }
    this.setClock(res);
    const answer: unknown = await res.json().catch(() => null);
    if (!res.ok) throw refusedBy(answer);
    if (answer === null) throw new Refused('lost');
    return answer as T;
  }
  private setClock(res: Response): void {
    const at = Date.parse(res.headers.get('date') ?? '');
    if (!Number.isNaN(at)) this.skew = Math.abs(at - this.deps.now()) > 2000 ? at - this.deps.now() : 0;
  }

  // ── Coming to the page ────────────────────────────────────────────────────────────────────

  /** The page opened, or came back into view. */
  async open(): Promise<void> {
    if (this.closed) return;
    if (this.stream) {
      // Her line is still being read, unless this device slept through it.
      if (this.deps.now() - this.lastHeard > QUIET_MS) this.stream.abort();
      return;
    }
    this.polls = 0;
    this.fails = 0;
    const opening = this.deps.opening.take() && this.asks === 'opening';
    await this.refresh(true);
    const no = Number(safeLocal.get(NO + this.userId));
    if (opening && this.onlyLocked && this.state.at === 'locked' && !(no && Math.abs(this.deps.now() - no) < AN_HOUR) && this.deps.opening.still()) await this.unlock(true);
  }

  /** Asks again in a while, once. */
  private again(ms: number): void {
    this.waiting?.();
    this.waiting = null;
    if (this.closed) return;
    this.waiting = this.deps.later(() => {
      this.waiting = null;
      if (this.closed || this.stream || !this.deps.visible()) return undefined; // open() asks when the page is back
      return this.refresh(false);
    }, ms);
  }
  /** What is on its way no longer counts, and nothing is asked until somebody says so. */
  private hush(): void { this.turn += 1; this.asking = false; this.waiting?.(); this.waiting = null; }

  /** How she is, now and then: "Awake" must not stand there from hours ago. Not while something else asks or waits; the wait until she wakes doesn't count, she may wake sooner. */
  look(): Promise<void> {
    return this.state.at === 'open' && !this.closed && !this.stream && !this.asking && (!this.waiting || this.state.mood === 'asleep') && this.deps.visible() ? this.refresh(false) : Promise.resolve();
  }

  /** Asks how she is and, when there may be something new (always with `whole`), for what was said. */
  private async refresh(whole: boolean): Promise<void> {
    if (this.closed) return;
    this.hush();
    const turn = this.turn;
    const late = () => this.closed || this.turn !== turn;
    this.asking = true;
    this.onlyLocked = false;
    try {
      const status = await this.ask<Status>('GET', '/status');
      if (late()) return;
      if (!status.unlocked) { if (status.approval) this.show(status.approval); this.lock(); this.onlyLocked = !this.state.card && !this.state.live; return; }
      const [run] = status.runs ?? [];
      const live = this.state.live;
      const followed = !!live && !run;
      const page = whole || this.gap || this.unknown || this.owed.some((o) => o.looks) || this.state.at !== 'open' || !run !== !live ? await this.ask<HistoryPage>('GET', `/history?limit=${PAGE}`) : null;
      if (late()) return;
      this.asking = false;
      this.fails = 0;
      const mood = status.novie ?? 'awake', wakes = status.wakes ?? null;
      const before = this.state.lines;
      this.set({ at: 'open', why: null, mood, wakes, ...(this.state.note?.cameBack ? {} : { note: null }), ...(page ? { lines: this.withOwed(page.messages.map(said), !!page.older, mood !== 'away'), older: page.older } : {}) });
      if (page) { this.gap = false; this.settle(before, !!run); }
      this.show(status.approval ?? null);
      // Whether she had started before she fell asleep, only a page knows that was there. Her door doesn't say it.
      const same = live?.run === run ? live : null, began = same?.began || same?.asleepUntil ? same.began : null;
      this.set({ live: run ? { ...(same ?? newLive({ run })), began, attached: false, lost: false, tool: null, asleepUntil: mood === 'asleep' ? wakes : null } : null });
      // Her last words can take a moment to reach the history.
      const missing = followed && this.state.lines.at(-1)?.kind === 'said' && (this.state.lines.at(-1) as { who: string }).who === 'him';
      if (missing) this.gap = true;
      this.askLater(run !== undefined, missing);
    } catch (e) {
      if (late()) return;
      this.asking = false;
      const { code, retryAfter } = codeOf(e);
      if (code === 'locked') { this.lock(); return; }
      const first = this.fails === 0;
      this.fails += 1;
      if (this.unknown && !this.unknown.back) this.giveBack(this.unknown, code, retryAfter);
      if (this.state.at !== 'open') this.set({ at: 'unreachable', why: code });
      else if (this.state.live) { this.gap = true; this.set({ live: { ...this.state.live, attached: false, lost: true } }); }
      else { this.set({ mood: 'away' }); if (first && !this.unknown) this.set({ note: { code, cameBack: false, retryAfter } }); }
      if (code !== 'update') this.again(RETRY_MS[Math.min(this.fails, RETRY_MS.length) - 1]!);
    }
  }

  /** When to ask next: soon while she is at it, when she wakes, now and then while she is not there, and otherwise not at all. */
  private askLater(running: boolean, missing: boolean): void {
    const { mood, wakes } = this.state;
    const left = wakes ? Date.parse(wakes) - (this.deps.now() + this.skew) : NaN;
    if (running && (mood !== 'asleep' || this.state.live?.stopping)) { this.again(this.polls < 10 ? 2000 : 5000); this.polls += 1; }
    else if (mood === 'asleep') this.again(running ? Math.min(Math.max(left + 1000, 5000) || 60_000, 60_000) : left > 0 ? left + 2000 : AWAY_MS);
    else if (missing && this.polls < 13) { this.again(2000); this.polls += 1; }
    else { const ms = Math.min(this.owedMs(), mood === 'away' ? AWAY_MS : Infinity); if (ms < Infinity) this.again(ms); }
  }

  /** What ended badly stays in its place until she has answered it: the history doesn't say that it failed, and a message she keeps may not be in it yet. */
  private withOwed(history: Said[], more: boolean, there: boolean): Line[] {
    const lines: Line[] = [...history], found = new Set<string>();
    this.owed = this.owed.filter((o) => {
      // It must not say that she is restarting when she is long there, or that an answer is coming when none has come for an hour.
      if (there && o.line.why === 'kept') o.line = { ...o.line, why: 'back' };
      if (o.looks) { o.looks -= 1; if (!o.looks) o.line = { ...o.line, why: o.kept ? 'silent' : 'gone' }; }
      // The history has its own id for it; its clock is another one, so a minute is allowed for.
      const at = history.findIndex((l) => l.id === o.mine.id || (l.who === 'him' && !found.has(l.id) && l.text.trim() === o.mine.text.trim() && Date.parse(l.at) > o.since - 60_000));
      if (at === -1) {
        const after = lines.findIndex((l) => l.kind === 'said' && Date.parse(l.at) > o.since);
        if (after !== 0 || !more) lines.splice(after === -1 ? lines.length : after, 0, o.mine, o.line);
        return true;
      }
      const mine = history[at]!, next = history[at + 1];
      found.add(mine.id);
      const half = !!o.line.text && next?.who === 'novie' && next.text.trim() === o.line.text.trim();
      if ((next?.who === 'novie' && !half) || (o.kept && allAnswered(history, at))) return false;
      lines.splice(lines.indexOf(mine) + 1, half ? 1 : 0, o.line);
      return true;
    });
    return lines;
  }
  /** When to look for an answer that is still to come: at once, in a while, or never. */
  private owedMs(): number {
    return Math.min(Infinity, ...this.owed.filter((o) => o.looks).map((o) => {
      if (o.kept) return AWAY_MS;
      const looked = LOOKS.away - o.looks;
      return looked ? RETRY_MS[Math.min(looked, RETRY_MS.length) - 1]! : 0;
    }));
  }

  /** The message nobody knew about: does she have it? Something runs, or these words are there once more than before. Wrong the other way round only costs a second
   *  press: same id. */
  private settle(before: Line[], running: boolean): void {
    const mine = this.unknown;
    if (!mine) return;
    this.unknown = null;
    const times = (all: Line[]) => all.filter((l) => l.kind === 'said' && l.who === 'him' && l.id !== mine.id && l.text.trim() === mine.text).length;
    if (!running && times(this.state.lines) <= times(before)) { if (!mine.back) this.giveBack(mine, 'lost'); return; }
    this.kept = null;
    if (!mine.back) return;
    const { draft } = this.state;
    // It went through after all: out of the box again, whatever he has added stays.
    const rest = draft.trim() === mine.text ? '' : draft.startsWith(`${mine.text}\n\n`) ? draft.slice(mine.text.length + 2) : draft;
    this.set({ draft: rest, note: null });
  }

  /** Her door wants a touch first. A question that waits stays: "Deny" and Stop work without one. */
  private lock(): void {
    this.hush();
    if (this.unknown && !this.unknown.back) this.giveBack(this.unknown, 'locked');
    this.set({ at: 'locked', note: null, ...(this.state.live?.attached ? {} : { live: null, lines: [], older: null }) });
  }

  async loadOlder(): Promise<void> {
    const { older, loadingOlder } = this.state;
    if (!older || loadingOlder) return;
    this.set({ loadingOlder: true });
    try {
      const page = await this.ask<HistoryPage>('GET', `/history?limit=${PAGE}&before=${encodeURIComponent(older)}`);
      if (this.state.older === older) this.set({ lines: [...page.messages.map(said), ...this.state.lines], older: page.older });
    } catch (e) {
      const { code, retryAfter } = codeOf(e);
      if (code === 'locked') this.lock();
      else if (code === 'not_found') this.set({ older: null }); // her door was restarted and no longer knows the page; a reload starts afresh
      else this.set({ note: { code, cameBack: false, retryAfter } });
    } finally { this.set({ loadingOlder: false }); }
  }

  // ── The passkey ───────────────────────────────────────────────────────────────────────────

  /** One touch, asked for by the press that is happening now. */
  private async touch(begin: () => Promise<{ challenge_id: string; options: unknown }>): Promise<{ challenge_id: string; credential: unknown }> {
    const asked = await begin();
    if (this.closed) throw new Refused('cancelled'); // nobody is asked for a finger after a sign-out
    try {
      return { challenge_id: asked.challenge_id, credential: await this.deps.touch(asked.options) };
    } catch (e) {
      const name = (e as { name?: string } | null)?.name;
      throw new Refused(name === 'NotAllowedError' || name === 'AbortError' ? 'cancelled' : 'no_passkey');
    }
  }

  /** `byItself`: nobody pressed (open() decides). It says nothing when the browser wants a press first: the button is there. */
  async unlock(byItself = false): Promise<void> {
    if (this.state.unlocking) return;
    this.set({ unlocking: true, unlockWhy: null });
    let shown = 0;
    try {
      const answer = await this.touch(async () => {
        const asked = await this.ask<{ challenge_id: string; options: unknown }>('POST', '/unlock', { step: 'begin' });
        if (this.closed || (byItself && !this.deps.opening.still())) throw new Refused('not_now');
        shown = this.deps.now();
        return asked;
      });
      await this.ask('POST', '/unlock', { step: 'answer', ...answer });
      safeLocal.set(HEARD + this.userId, '1');
      if (this.stream) this.set({ at: 'open' }); else await this.refresh(true);
    } catch (e) {
      const { code } = codeOf(e);
      const browsers = byItself && code === 'cancelled' && this.deps.now() - shown < AT_ONCE;
      if (!browsers && ['cancelled', 'no_passkey', 'touch_refused', 'challenge_over'].includes(code)) safeLocal.set(NO + this.userId, String(this.deps.now()));
      this.set({ unlockWhy: browsers || code === 'not_now' ? null : code });
    } finally { this.set({ unlocking: false }); }
  }
  /** Whether he has already been told about a finger asked for out of nowhere. */
  heard(): boolean { return safeLocal.get(HEARD + this.userId) === '1'; }

  // ── Talking ───────────────────────────────────────────────────────────────────────────────

  type(draft: string): void { this.set({ draft, ...(this.state.note ? { note: null } : {}) }); }

  async send(): Promise<void> {
    if (this.closed) return;
    if (this.state.live?.lost && this.state.draft.trim()) {
      // First what became of the answer that broke off; then his next words, in their order. If she is still at it, they wait in the box.
      await this.refresh(true);
      if (this.state.live?.lost) this.set({ note: { code: 'lost', cameBack: false, retryAfter: null } });
    }
    const text = this.state.draft.trim();
    if (!text || this.state.live || this.state.at !== 'open') return;
    const mine = this.kept?.text === text ? this.kept : { id: this.deps.uuid(), text };
    // What is being asked just now would be older than this message, so it is dropped and made up for afterwards.
    if (this.asking || (this.unknown && this.unknown.id !== mine.id)) this.gap = true;
    this.unknown = null;
    this.hush();
    this.lastHeard = this.deps.now();
    this.kept = mine;
    const line: Line = { kind: 'said', id: mine.id, who: 'him', at: new Date(this.deps.now()).toISOString(), text, cut: false, pictures: 0 };
    this.set({ draft: '', note: null, live: newLive(), sent: mine.id, lines: [...this.state.lines, line] });
    const stream = this.stream = new AbortController();
    const heard = { accepted: false, over: false };
    let failure: Refused | null = null;
    try {
      const res = await this.deps.fetch(`${BASE}/send`, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ message_id: mine.id, text }), signal: stream.signal });
      this.setClock(res);
      if (!res.ok || !res.body) throw refusedBy(await res.json().catch(() => null));
      await this.read(res.body, stream, heard);
      if (!heard.over) throw new Refused('lost');
    } catch (e) { failure = codeOf(e); }
    this.stream = null;
    if (this.closed) return;
    if (!failure) {
      this.set({ live: null, card: null });
      const ms = Math.min(this.owedMs(), this.gap ? 2000 : Infinity);
      if (ms === 0) await this.refresh(true); else if (ms < Infinity) this.again(ms);
      return;
    }
    await this.after(failure, mine, heard.accepted);
  }

  /** What a broken or refused answer means for his message. */
  private async after({ code, retryAfter }: Refused, mine: { id: string; text: string }, accepted: boolean): Promise<void> {
    const live = { ...(this.state.live ?? newLive()), attached: false };
    this.polls = 0;
    this.fails = 0;
    // She has it: what she has said so far stays, and her answer is found again.
    if (accepted || code === 'already_sent') { this.kept = null; this.gap = true; this.set({ live }); await this.refresh(true); return; }
    // Nobody knows.
    if (code === 'lost' || code === 'update') { this.unknown = { ...mine, back: false }; this.set({ live }); await this.refresh(true); return; }
    this.giveBack(mine, code, retryAfter);
    if (code === 'locked') { this.lock(); return; }
    if (code === 'away') this.set({ mood: 'away' });
    // Sending called off the wait for an earlier answer.
    const ms = Math.min(this.owedMs(), code === 'away' ? AWAY_MS : Infinity, this.gap ? 2000 : Infinity);
    if (ms < Infinity) this.again(ms);
  }

  /** His words go back into the box, before anything he has typed since. */
  private giveBack(mine: { id: string; text: string }, code: Code, retryAfter: number | null = null): void {
    const { draft, lines } = this.state;
    this.kept = { id: mine.id, text: mine.text };
    if (this.unknown) this.unknown.back = true;
    this.set({ live: null, card: null, lines: lines.filter((l) => l.id !== mine.id), draft: draft.trim() ? `${mine.text}\n\n${draft}` : mine.text, note: { code, cameBack: true, retryAfter } });
  }

  private async read(body: ReadableStream<Uint8Array>, stream: AbortController, heard: { accepted: boolean; over: boolean }): Promise<void> {
    const reader = body.getReader();
    const decoder = new TextDecoder();
    const buffer = { text: '' };
    let quiet = () => {};
    stream.signal.addEventListener('abort', () => { void reader.cancel().catch(() => {}); });
    try {
      for (;;) {
        quiet = this.deps.later(() => stream.abort(), QUIET_MS);
        const { done, value } = await reader.read();
        quiet();
        if (done) return;
        this.lastHeard = this.deps.now();
        buffer.text += decoder.decode(value, { stream: true });
        for (const event of framesOf(buffer)) this.hear(event, heard);
      }
    } finally { quiet(); }
  }

  private hear(e: Record<string, unknown>, heard: { accepted: boolean; over: boolean }): void {
    const live = this.state.live ?? newLive();
    switch (e.event) {
      case 'accepted': heard.accepted = true; this.kept = null; this.set({ mood: 'answering', live: { ...live, run: String(e.run) } }); return;
      case 'asleep': this.set({ mood: 'asleep', wakes: String(e.until), live: { ...live, asleepUntil: String(e.until) } }); return;
      case 'text': this.set({ mood: 'answering', live: { ...live, began: true, text: live.text + String(e.add), tool: null, asleepUntil: null } }); return;
      case 'aside': this.set({ mood: 'answering', live: { ...live, began: true, aside: String(e.text), asleepUntil: null } }); return;
      case 'tool': this.set({ mood: 'answering', live: { ...live, began: true, tool: e.state === 'started' ? String(e.name) : null, asleepUntil: null } }); return;
      case 'approval': this.set({ live: { ...live, began: true } }); this.show(e as unknown as Card); return;
      case 'approval_over': if (this.state.card?.request === e.request) this.decided(String(e.request), e.result as Outcome); return; // only of the one he sees
      case 'reply': {
        // At her step limit she stopped by herself and summed up: that is her answer, not a fault.
        const limit = e.result === 'failed' && e.code === 'limit';
        const result = !limit ? e.result as 'completed' | 'stopped' | 'failed' : String(e.text).trim() ? 'completed' : 'stopped';
        const why = result === 'failed' ? failedBy(e.code) : undefined;
        const line: Said = { kind: 'said', id: `reply-${String(e.run)}`, who: 'novie', at: new Date(this.deps.now()).toISOString(), text: String(e.text), cut: e.cut === true, pictures: Number(e.pictures) || 0, result, why };
        const mine = [...this.state.lines].reverse().find((l): l is Said => l.kind === 'said' && l.who === 'him');
        if (why && mine) this.owed.push({ mine, line, since: Date.parse(mine.at) + this.skew, looks: why === 'kept' || why === 'away' ? LOOKS[why] : 0, kept: why === 'kept' });
        this.set({ mood: why === 'kept' || why === 'away' ? 'away' : 'awake', live: null, card: null, lines: [...this.state.lines, line] });
        return;
      }
      case 'end': heard.over = true; return;
      case 'error': heard.over = true; throw refusedBy(e);
      case 'alive': this.tell(); return; // a long quiet step: she is still at it
      default: // something newer than this page
    }
  }

  /** Whether nothing of hers runs on because of it: true too when there was nothing to stop any more. */
  async stop(): Promise<boolean> {
    const live = this.state.live;
    if (!live?.run) return !live;
    if (this.stopping) return this.stopping;
    if (live.stopping) return true;
    this.stopping = this.askStop(live, live.run).finally(() => { this.stopping = null; });
    return this.stopping;
  }
  private async askStop(live: Live, run: string): Promise<boolean> {
    this.set({ live: { ...live, stopping: true }, note: null });
    try { await this.ask('POST', '/stop', { run }); if (!this.stream) await this.refresh(false); return true; } catch (e) {
      const { code, retryAfter } = codeOf(e);
      if (!this.state.live) return true;
      if (code === 'not_found') { this.set({ live: { ...this.state.live, stopping: false, run: null } }); if (!this.stream) await this.refresh(true); return true; }
      this.set({ live: { ...this.state.live, stopping: false }, note: { code, cameBack: false, retryAfter } });
      return false;
    }
  }

  // ── Speaking ──────────────────────────────────────────────────────────────────────────────

  /** His voice to the listening service on his own machine, and the words back. Null when nobody is here any more to read them. */
  async writeDown(sound: Uint8Array<ArrayBuffer>, signal: AbortSignal): Promise<Heard> {
    if (this.closed) return null;
    const stop = new AbortController();
    const quiet = this.deps.later(() => stop.abort(), HEAR_MS);
    signal.addEventListener('abort', () => stop.abort());
    try {
      const res = await this.deps.fetch(`${BASE}/hear`, { method: 'POST', headers: { 'Content-Type': 'application/octet-stream' }, body: sound, signal: stop.signal });
      const answer = await res.json().catch(() => null) as { text?: unknown; code?: unknown } | null;
      if (this.closed || signal.aborted) return null;
      if (res.ok && typeof answer?.text === 'string') return { text: answer.text };
      if (answer?.code === 'locked') { this.lock(); return null; }
      return { why: HEAR_WHY[String(answer?.code)] ?? 'away' };
    } catch { return this.closed || signal.aborted ? null : { why: 'away' }; } finally { quiet(); }
  }

  // ── Her question ──────────────────────────────────────────────────────────────────────────

  private show(card: Card | null): void {
    if (!card || this.answered.has(card.request)) { if (this.state.card) this.set({ card: null }); return; }
    if (this.state.card?.request === card.request) return;
    const left = Date.parse(card.expires) - (this.deps.now() + this.skew);
    this.set({ card, cardEnds: this.deps.now() + Math.min(Math.max(Number.isNaN(left) ? 0 : left, 0), FIVE_MINUTES), cardBusy: false, cardWhy: null });
  }

  /** The card goes away and one line says what became of it, once. */
  private decided(request: string, outcome: Outcome): void {
    if (this.answered.has(request)) return;
    this.answered.add(request);
    this.set({ lines: [...this.state.lines, { kind: 'answered', id: `answered-${request}`, outcome }], ...(this.state.card?.request === request ? { card: null, cardBusy: false, cardWhy: null } : {}) });
  }

  /** "Allow once": its own touch, for this question alone. */
  allow = (): Promise<void> => this.answer('once');
  /** "Deny": one press, no touch. */
  deny = (): Promise<void> => this.answer('deny');

  private async answer(choice: 'once' | 'deny'): Promise<void> {
    const card = this.state.card;
    if (!card || this.state.cardBusy || !card.choices.includes(choice)) return;
    const which = { run: card.run, request: card.request, generation: card.generation, choice };
    this.set({ cardBusy: true, cardWhy: null });
    try {
      const touch = choice === 'once' ? await this.touch(() => this.ask('POST', '/approval', { step: 'begin', ...which })) : {};
      const done = await this.ask<{ choice?: string }>('POST', '/approval', { step: 'answer', ...which, ...touch });
      if (done.choice !== choice) throw new Refused('door_failed');
      this.decided(card.request, choice);
    } catch (e) {
      const { code } = codeOf(e);
      if (this.state.card?.request !== card.request) return;
      if (code === 'approval_over' || code === 'not_found') { this.answered.add(card.request); this.set({ card: null, note: { code: 'approval_over', cameBack: false, retryAfter: null } }); return; }
      this.set({ cardWhy: code });
      if (code === 'locked') this.lock();
    } finally { if (this.state.card?.request === card.request) this.set({ cardBusy: false }); }
  }
}

interface Status { unlocked: boolean; novie?: Mood; wakes?: string | null; runs?: string[]; approval?: Card | null }
interface HistoryPage { messages: { message: string; at: string; who: 'him' | 'novie'; text: string; cut: boolean; pictures: number }[]; older: string | null }
/** Several messages of his in a row and then at least as many answers: she has read them all before the first answer was written down. */
function allAnswered(history: Said[], at: number): boolean {
  let from = at, to = at, hers = 0;
  while (history[from - 1]?.who === 'him') from -= 1;
  while (history[to + 1]?.who === 'him') to += 1;
  while (history[to + 1 + hers]?.who === 'novie') hers += 1;
  return hers >= to - from + 1;
}
const FAILED = new Set<unknown>(['kept', 'away', 'model', 'too_long', 'door']);
/** An older door gives no reason, a newer one may give one that this page doesn't know. */
const failedBy = (code: unknown): Failed => (FAILED.has(code) ? code as Failed : 'failed');
const said = (m: HistoryPage['messages'][number]): Said => ({ kind: 'said', id: m.message, who: m.who, at: m.at, text: m.text, cut: m.cut, pictures: m.pictures });

let current: NovieTab | null = null;
let looking: ReturnType<typeof setInterval> | null = null;
/** What he had written when his session ran out, until he is signed in again: in this page's memory only, and for him only. */
let unsent: Unsent | null = null;
/** The one chat of this account in this tab. It stays when he looks at another page, and goes with the account. */
export function novieTabOf(userId: string): NovieTab {
  if (current?.userId !== userId) {
    current?.close();
    current = new NovieTab(userId, undefined, unsent?.userId === userId ? unsent : null);
    unsent = null;
    // Also while he is on another page: her sign in the menus says how she is.
    looking ??= setInterval(() => { void current?.look(); }, LOOK_MS);
    (looking as { unref?: () => void }).unref?.();
  }
  return current;
}
// Wherever the ordinary chats are forgotten, so is this one: a sign-out, a session that is gone, another account in this browser. Only his own unsent words
// outlive a session that ran out under him; a sign-out, or anybody else signing in, takes them too.
registerNovieClearer((how, userId) => {
  if (how === 'signed-in') { if (unsent && unsent.userId !== userId) unsent = null; return; }
  if (how === 'ran-out') unsent = current?.unsent() ?? unsent; else if (how === 'left' || current) unsent = null;
  current?.close();
  current = null;
});

export function useNovieTab(userId: string, given?: NovieTab): [NovieState, NovieTab] {
  const tab = useMemo(() => given ?? novieTabOf(userId), [userId, given]);
  const state = useSyncExternalStore(tab.subscribe, tab.snapshot, tab.snapshot);
  useEffect(() => {
    void tab.open();
    const back = () => { if (document.visibilityState === 'visible') void tab.open(); };
    document.addEventListener('visibilitychange', back);
    window.addEventListener('online', back);
    return () => { document.removeEventListener('visibilitychange', back); window.removeEventListener('online', back); };
  }, [tab]);
  return [state, tab];
}
