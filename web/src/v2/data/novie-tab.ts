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
//
// He may write while she answers. Her service takes the messages of this chat one after the other, never two together, and one that still waits can be taken
// back before she reads it. `now` is the one she is at, `talks` are the ones behind it. Each has a line of its own from the server; what comes on the line of
// one that still waits is kept until its turn. They leave this page one by one, each after the one before has arrived, so they can't change places.
import { useEffect, useMemo, useSyncExternalStore } from 'react';
import { apiFetch } from '../../shared/api';
import { safeLocal } from '../../shared/safe-storage';
import { NovieFiles, realFileDeps, type Attached, type FileDeps, type Held } from './novie-files';
import { registerNovieClearer } from './streaming-state';

const BASE = '/api/novie-tab';
export const FIVE_MINUTES = 300_000;
/** The door says something every 15 s. */
export const QUIET_MS = 60_000;
/** How long to wait before asking again: while nothing gets through, and while she is not there. */
const RETRY_MS = [2000, 5000, 10_000, 30_000] as const;
const AWAY_MS = 30_000;
/** Her door takes five at once: the one she is at, and what waits behind it. */
export const MOST = 5;
/** How often the page looks for an answer that she keeps (an hour), or may still give (about four minutes). */
const LOOKS = { kept: 120, away: 12 } as const;
const HEARD = 'noevia.v2.novieTab.heard.';
const PAGE = 50;

/** Why something did not work: the server's codes, `lost` for a line that broke or never came up, `cancelled` for a passkey window that was closed. */
export type Code = 'bad_request' | 'too_large' | 'locked' | 'touch_refused' | 'challenge_over' | 'not_found' | 'approval_over' | 'already_sent' | 'too_many'
  | 'away' | 'door_failed' | 'lost' | 'update' | 'cancelled' | 'no_passkey' | 'full' | 'unfinished';
export type Mood = 'awake' | 'answering' | 'asleep' | 'away';
/** Why an answer of hers failed. `kept`: she has the message and answers later, so it is never to be sent again; the page makes `back` of it once she is there
 *  again, and `silent` when nothing has come for an hour. `away`: she may have it and still answer; `gone` is what becomes of that when nothing has come. */
export type Failed = 'kept' | 'back' | 'silent' | 'away' | 'gone' | 'model' | 'too_long' | 'door' | 'failed';
export type Outcome = 'once' | 'deny' | 'expired' | 'stopped';

export interface Card { run: string; request: string; generation: number; command: string; reason: string; choices: ('once' | 'deny')[]; expires: string }
export interface Shown { picture: string; type: string; size: number }
export type Line =
  | { kind: 'said'; id: string; who: 'him' | 'novie'; at: string; text: string; cut: boolean; pictures: number; result?: 'completed' | 'stopped' | 'failed'; why?: Failed; /** The names of what went with it, pictures left out. */ files: string[]; /** Pictures that can be fetched. */ shown: Shown[]; /** His own pictures, small, until the history has them. */ previews?: string[] }
  | { kind: 'answered'; id: string; outcome: Outcome };
type Said = Extract<Line, { kind: 'said' }>;
export interface Live { run: string | null; text: string; aside: string; tool: string | null; asleepUntil: string | null; /** Whether she had started on it, so she goes on rather than begins when she wakes. null: found again, and nobody says. */ began: boolean | null; stopping: boolean; /** Read from her line; otherwise found again and asked after. */ attached: boolean; /** The connection is gone; she is asked after as soon as it is back. */ lost: boolean }

/** What she is up to. `own`: something of her own, never what. `words` and the numbers only when she says them herself. */
export interface Doing { kind: 'here' | 'elsewhere' | 'own' | 'night'; words: string | null; done: number | null; of: number | null; since: number | null }
/** Where something of hers still runs. `unknown`: the app doesn't know. Only an empty list means that everything has stopped. */
export type Place = 't3' | 'phone' | 'terminal' | 'tab' | 'beat' | 'elsewhere' | 'job' | 'helper' | 'program' | 'night' | 'unknown';

/** A day of this chat; `before` opens the page of history that ends with it, null is the newest one. */
export interface Day { day: string; messages: number; before: string | null }
/** An earlier day, open instead of now. */
export interface Past { day: string; lines: Line[]; older: string | null }

/** A message of his that she hasn't begun on. `run` is there once she has it; from then on it can be taken back. */
export interface Waiting { id: string; text: string; run: string | null; taking: boolean; files: string[]; previews: string[]; /** Her door gave only its beginning, so it can't come back into the box whole. */ cut: boolean }

export interface NovieState {
  at: 'checking' | 'locked' | 'open' | 'unreachable';
  why: Code | null;
  mood: Mood;
  wakes: string | null;
  lines: Line[];
  older: string | null;
  loadingOlder: boolean;
  live: Live | null;
  /** What goes with his next message, and whether her door takes files at all. */
  files: Attached[];
  takesFiles: boolean;
  doing: Doing | null;
  /** Her door can stop everything of hers. An older one can't, and then there is no button for it. */
  stopsAll: boolean;
  /** The days with messages, newest first; null until asked, and with a door that doesn't tell. */
  days: Day[] | null;
  moreDays: boolean;
  past: Past | null;
  waiting: Waiting[];
  /** How many more of his wait that this page doesn't have the words of: it was opened after he sent them, and an older door doesn't tell. */
  more: number;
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
  files: FileDeps;
}

const realDeps: Deps = {
  fetch: (path, init) => apiFetch(path, init),
  touch: async (options) => (await import('@simplewebauthn/browser')).startAuthentication({ optionsJSON: options as never }),
  uuid: () => crypto.randomUUID(),
  now: () => Date.now(),
  later: (fn, ms) => { const timer = setTimeout(fn, ms); return () => clearTimeout(timer); },
  visible: () => typeof document === 'undefined' || document.visibilityState === 'visible',
  files: realFileDeps,
};

class Refused extends Error {
  constructor(readonly code: Code, readonly retryAfter: number | null = null, readonly run: string | null = null) { super(code); }
}

const CODES = new Set<string>(['bad_request', 'too_large', 'locked', 'touch_refused', 'challenge_over', 'not_found', 'approval_over', 'already_sent', 'too_many', 'away', 'door_failed', 'lost', 'update', 'unfinished']);
const refusedBy = (body: unknown): Refused => {
  const b = (body ?? {}) as { code?: unknown; retry_after?: unknown; run?: unknown };
  return new Refused(typeof b.code === 'string' && CODES.has(b.code) ? b.code as Code : 'door_failed', typeof b.retry_after === 'number' ? b.retry_after : null, typeof b.run === 'string' ? b.run : null);
};
const codeOf = (e: unknown): Refused => (e instanceof Refused ? e : new Refused('lost'));

/** A message of his whose answer failed. `looks`: how often this page still looks for the answer. */
interface Owed { mine: Said; line: Said; since: number; looks: number; kept: boolean }

/** One message of his and the line her answer comes on. */
interface Talk {
  id: string; text: string; cut: boolean; line: Said; since: number; files: Held[];
  run: string | null;
  /** It has left this page, whether or not it arrived. */ posted: boolean;
  /** It is about to leave or its line is open. */ busy: boolean;
  stream: AbortController | null;
  /** What came before its turn. */ early: Record<string, unknown>[];
  /** Its line has said everything. */ over: boolean;
  taking: boolean;
  /** Stopped before a word of hers: she may never have read it. */ unread: boolean;
  /** She got it after the last asking had begun, so that one can't know of it. */ fresh: boolean;
  /** The page has already asked because of it. */ asked: boolean;
}

interface Unsent { userId: string; draft: string; kept: { id: string; text: string } | null }

const START: NovieState = {
  at: 'checking', why: null, mood: 'awake', wakes: null, lines: [], older: null, loadingOlder: false, live: null, sent: null, files: [], takesFiles: false, doing: null, stopsAll: false, days: null, moreDays: false, past: null, waiting: [], more: 0, card: null, cardEnds: 0, cardBusy: false, cardWhy: null,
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
  private kept: { id: string; text: string; files?: string } | null = null;
  readonly files: NovieFiles;
  private now: Talk | null = null;
  private talks: Talk[] = [];
  /** Until the message before has arrived. */
  private leaving: Promise<void> = Promise.resolve();
  private lastHeard = 0;
  /** Not known whether she has it. `back`: it stands in the box again meanwhile. */
  private unknown: { id: string; text: string; back: boolean } | null = null;
  /** Something may have been said that this page has not seen. */
  private gap = false;
  /** Every asking has a number; an older one no longer speaks. */
  private turn = 0;
  private asking = false;
  /** The day he asked for last. */
  private wanted: string | null = null;
  private waiting: (() => void) | null = null;
  private owed: Owed[] = [];
  private polls = 0;
  private fails = 0;
  /** The server's clock minus this device's. */
  private skew = 0;
  private readonly answered = new Set<string>();
  private readonly gone = new Set<string>();

  constructor(readonly userId: string, private readonly deps: Deps = realDeps, unsent: Unsent | null = null) {
    this.files = new NovieFiles((files) => this.set({ files }), deps.files);
    if (unsent) { this.kept = unsent.kept; this.state = { ...START, draft: unsent.draft }; }
  }

  /** What he wrote and she does not have: the box, and a message that was on its way. */
  unsent(): Unsent | null {
    const going = this.going().filter((t) => !t.run);
    const words = joined([...going.map((t) => t.text), this.state.draft]);
    return words ? { userId: this.userId, draft: words, kept: this.kept ?? (going[0] ? { id: going[0].id, text: going[0].text } : null) } : null;
  }
  private going(): Talk[] { return this.now ? [this.now, ...this.talks] : this.talks; }

  subscribe = (fn: () => void): (() => void) => { this.listeners.add(fn); return () => { this.listeners.delete(fn); }; };
  snapshot = (): NovieState => this.state;
  private set(next: Partial<NovieState>): void {
    if (this.closed) return;
    this.state = { ...this.state, ...next };
    for (const fn of [...this.listeners]) fn();
  }

  /** Forgets everything and reads no further (another account, a sign-out). She goes on by herself. */
  close(): void { this.closed = true; this.files.close(); for (const t of this.going()) t.stream?.abort(); this.waiting?.(); this.state = START; this.kept = null; this.unknown = null; this.owed = []; this.now = null; this.talks = []; }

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
    const lines = this.going().filter((t) => t.stream);
    // Her line is still being read, unless this device slept through it.
    if (lines.length && this.deps.now() - this.lastHeard > QUIET_MS) { for (const t of lines) t.stream?.abort(); return; }
    if (this.now?.stream) { this.sendRest(); return; }
    this.polls = 0;
    this.fails = 0;
    await this.refresh(true);
  }

  /** Asks again in a while, once. */
  private again(ms: number): void {
    this.waiting?.();
    this.waiting = null;
    if (this.closed) return;
    this.waiting = this.deps.later(() => {
      this.waiting = null;
      if (this.closed || this.now?.stream || !this.deps.visible()) return undefined; // open() asks when the page is back
      return this.refresh(false);
    }, ms);
  }
  /** What is on its way no longer counts, and nothing is asked until somebody says so. */
  private hush(): void { this.turn += 1; this.asking = false; this.waiting?.(); this.waiting = null; }

  /** Asks how she is and, when there may be something new (always with `whole`), for what was said. */
  private async refresh(whole: boolean): Promise<void> {
    if (this.closed || this.now?.stream) return;
    this.hush();
    const turn = this.turn;
    const late = () => this.closed || this.turn !== turn;
    this.asking = true;
    for (const t of this.talks) t.fresh = false;
    try {
      const status = await this.ask<Status>('GET', '/status');
      if (late()) return;
      if (!status.unlocked) { this.lock(); return; }
      const runs = status.runs ?? [], [run] = runs;
      this.adopt(status.waiting ?? []);
      const live = this.state.live;
      const followed = !!live && !run;
      const page = whole || this.gap || this.unknown || this.owed.some((o) => o.looks) || this.state.at !== 'open' || !run !== !live || (run && run !== live?.run) ? await this.ask<HistoryPage>('GET', `/history?limit=${PAGE}`) : null;
      if (late()) return;
      this.asking = false;
      this.fails = 0;
      const mood = status.novie ?? 'awake', wakes = status.wakes ?? null;
      const before = this.state.lines;
      this.sort(runs);
      this.set({ at: 'open', why: null, mood, wakes, doing: status.doing ?? null, stopsAll: status.waiting != null, takesFiles: status.waiting != null, ...(this.state.note?.cameBack ? {} : { note: null }), ...(page ? { lines: this.withMine(this.withOwed(page.messages.map(said), !!page.older, mood !== 'away')), older: page.older } : {}) });
      if (page) { this.gap = false; this.settle(before, !!run); }
      this.show(status.approval ?? null);
      const now = this.now as Talk | null; // `sort` may have found it
      // Whether she had started before she fell asleep: her door lists what she hasn't read. An older one doesn't, and then only a page knows that was there.
      const same = live?.run === run ? live : null;
      const began = status.waiting ? !status.waiting.some((w) => w.run === run) : same?.began || same?.asleepUntil ? same.began : null;
      this.set({ live: run ? { ...(same ?? newLive({ run })), began, attached: !!now?.stream, lost: false, tool: null, asleepUntil: mood === 'asleep' ? wakes : null } : null });
      // Her last words can take a moment to reach the history.
      const missing = followed && this.state.lines.at(-1)?.kind === 'said' && (this.state.lines.at(-1) as { who: string }).who === 'him';
      if (missing) this.gap = true;
      if (now?.stream || now?.over) { await this.catchUp(now); return; }
      if (!run && await this.next()) return;
      this.sendRest();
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

  /** What her door says of his messages that she hasn't read: after a reload, or on another device, the page has their words from there. */
  private adopt(waiting: NonNullable<Status['waiting']>): void {
    for (const { run, message_id: id, since, why, text, cut } of waiting) {
      const mine = this.going().find((t) => t.id === id);
      if (mine) { mine.run ??= run; continue; }
      const talk = { ...aTalk(id, text, since - this.skew, since), run, posted: true, cut };
      talk.line.cut = cut;
      if (why !== 'kept') { this.talks.push(talk); continue; }
      // Its run is over; her answer comes into the history.
      if (!this.owed.some((o) => o.mine.id === id)) this.owe(talk.line, { ...talk.line, id: `reply-${run}`, who: 'novie', text: '', cut: false, result: 'failed', why: 'kept' });
    }
    if (waiting.length) this.talks.sort((a, b) => a.since - b.since);
  }

  /** What runs at her door, in the order it came, against what this page has sent: which one she is at, which still wait, which are over. */
  private sort(runs: string[]): void {
    const [run] = runs;
    if (!run || this.now?.run !== run) this.now = null;
    this.talks = this.talks.filter((t) => {
      if (!t.run || t.fresh || runs.includes(t.run)) return true;
      // Over already, and the history has it. Only why it failed is said nowhere else.
      const end = t.early.find((e) => e.event === 'reply' && e.result === 'failed');
      if (end) this.owe(t.line, replyOf(end, this.deps.now()));
      t.stream?.abort();
      return false;
    });
    if (run && !this.now) {
      this.now = this.talks.find((t) => t.run === run) ?? null;
      this.talks = this.talks.filter((t) => t !== this.now);
    }
    const mine = this.talks.filter((t) => (t.run ? runs.includes(t.run) : t.posted)).length;
    this.set({ more: Math.max(0, runs.length - (run ? 1 : 0) - mine) });
    this.tellWaiting();
  }
  private tellWaiting(): void { this.set({ waiting: this.talks.map(({ id, text, run, taking, cut, line }) => ({ id, text, run, taking, cut, files: line.files, previews: line.previews ?? [] })) }); }
  /** The message she is at, when the history doesn't have it yet. */
  private withMine(lines: Line[]): Line[] {
    const { now } = this, last = [...lines].reverse().find((l) => l.kind === 'said' && l.who === 'him');
    return !now || (last && isIt(last, now)) ? lines : [...lines, now.line];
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
      const at = history.findIndex((l) => !found.has(l.id) && isIt(l, { id: o.mine.id, text: o.mine.text, since: o.since }));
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
    this.wanted = null;
    this.set({ at: 'locked', note: null, days: null, past: null, ...(this.state.live?.attached ? {} : { live: null, lines: [], older: null }) });
  }

  async loadOlder(): Promise<void> {
    const { past, loadingOlder } = this.state;
    const older = (past ?? this.state).older;
    if (!older || loadingOlder) return;
    // He may have gone to another day, or back to now, before it comes.
    const still = () => this.state.past?.day === past?.day && (this.state.past ?? this.state).older === older;
    const put = (more: Line[], next: string | null) => { const { past: open } = this.state; this.set(open ? { past: { ...open, lines: [...more, ...open.lines], older: next } } : { lines: [...more, ...this.state.lines], older: next }); };
    this.set({ loadingOlder: true });
    try {
      const page = await this.ask<HistoryPage>('GET', `/history?limit=${PAGE}&before=${encodeURIComponent(older)}`);
      if (still()) put(page.messages.map(said), page.older);
    } catch (e) {
      const { code, retryAfter } = codeOf(e);
      if (code === 'locked') this.lock();
      else if (code === 'not_found') { if (still()) put([], null); } // her door was restarted and no longer knows the page; a reload starts afresh
      else this.set({ note: { code, cameBack: false, retryAfter } });
    } finally { this.set({ loadingOlder: false }); }
  }

  // ── Earlier days ──────────────────────────────────────────────────────────────────────────

  /** Which days there are. A door from before this, or one that doesn't answer, leaves the list away. */
  async loadDays(): Promise<void> {
    if (this.state.at !== 'open') return;
    try {
      const { days, more } = await this.ask<{ days: Day[]; more: boolean }>('GET', `/days?zone=${encodeURIComponent(Intl.DateTimeFormat().resolvedOptions().timeZone)}`);
      if (this.state.at === 'open') this.set({ days, moreDays: more });
    } catch (e) { if (codeOf(e).code === 'locked') this.lock(); }
  }
  /** Opens the talk where that day ends. */
  async openDay(day: string): Promise<void> {
    this.wanted = day;
    for (const again of [true, false]) {
      const found = this.state.days?.find((d) => d.day === day);
      if (!found?.before) { this.backToNow(); return; }
      try {
        const page = await this.ask<HistoryPage>('GET', `/history?limit=${PAGE}&before=${encodeURIComponent(found.before)}`);
        if (this.wanted === day && this.state.at === 'open') this.set({ past: { day, lines: page.messages.map(said), older: page.older } });
        return;
      } catch (e) {
        const { code, retryAfter } = codeOf(e);
        if (this.wanted !== day) return;
        if (code === 'locked') { this.lock(); return; }
        // With a long history her door forgets old marks: the days are asked for once more before anything is said.
        if (code === 'not_found' && again) { await this.loadDays(); continue; }
        this.set({ note: { code, cameBack: false, retryAfter } });
        return;
      }
    }
  }
  backToNow(): void { this.wanted = null; this.set({ past: null }); }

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

  async unlock(): Promise<void> {
    if (this.state.unlocking) return;
    this.set({ unlocking: true, unlockWhy: null });
    try {
      const answer = await this.touch(() => this.ask('POST', '/unlock', { step: 'begin' }));
      await this.ask('POST', '/unlock', { step: 'answer', ...answer });
      safeLocal.set(HEARD + this.userId, '1');
      if (this.now?.stream) this.set({ at: 'open' }); else await this.refresh(true);
    } catch (e) { this.set({ unlockWhy: codeOf(e).code }); } finally { this.set({ unlocking: false }); }
  }
  /** Whether he has already been told about a finger asked for out of nowhere. */
  heard(): boolean { return safeLocal.get(HEARD + this.userId) === '1'; }

  // ── Talking ───────────────────────────────────────────────────────────────────────────────

  type(draft: string): void { this.set({ draft, ...(this.state.note ? { note: null } : {}) }); }

  async send(): Promise<void> {
    if (this.closed) return;
    if (this.state.live?.lost && (this.state.draft.trim() || this.files.count)) {
      // First what became of the answer that broke off; then his next words, in their order. If she is still at it, they wait in the box.
      await this.refresh(true);
      if (this.state.live?.lost) { this.set({ note: { code: 'lost', cameBack: false, retryAfter: null } }); return; }
    }
    const text = this.state.draft.trim();
    if ((!text && !this.files.count) || !this.files.ready || this.state.at !== 'open') return;
    const { live, more } = this.state;
    const first = !live && !this.now && !this.talks.length;
    if ((this.now || live ? 1 : 0) + this.talks.length + more >= MOST) { this.set({ note: { code: 'full', cameBack: false, retryAfter: null } }); return; }
    const files = this.files.take(), same = files.map((f) => f.id).join();
    const id = this.kept?.text === text && (this.kept.files ?? '') === same ? this.kept.id : this.deps.uuid();
    const at = this.deps.now();
    const talk = { ...aTalk(id, text, at, at + this.skew), files };
    talk.line.files = files.filter((f) => !f.preview).map((f) => f.name);
    talk.line.previews = files.flatMap((f) => f.preview ?? []);
    this.wanted = null;
    this.set({ draft: '', note: null, past: null }); // what he writes is said now
    if (first) {
      // What is being asked just now would be older than this message, so it is dropped and made up for afterwards.
      if (this.asking || (this.unknown && this.unknown.id !== id)) this.gap = true;
      this.unknown = null;
      this.hush();
      this.lastHeard = at;
      this.kept = { id, text, files: same };
      this.begin(talk);
    } else { this.talks.push(talk); this.tellWaiting(); }
    this.set({ sent: id });
    await this.carry(talk);
  }

  /** Her turn to read this one. */
  private begin(talk: Talk): void {
    this.now = talk;
    this.set({ live: newLive({ run: talk.run }), card: null, lines: [...this.state.lines, talk.line], ...(talk.run ? { mood: 'answering' as const } : {}) });
  }

  /** Takes one message to her and reads its line to the end. */
  private async carry(talk: Talk): Promise<void> {
    talk.busy = true;
    const before = this.leaving;
    let arrived = () => {};
    this.leaving = new Promise((r) => { arrived = r; });
    await before;
    // Not before the ones ahead of it are known to be with her: `refresh` and `next` try again.
    const ahead = this.talks.slice(0, Math.max(0, this.talks.indexOf(talk)));
    if (this.closed || !this.going().includes(talk) || (talk !== this.now && (this.unknown || (this.now && !this.now.run) || ahead.some((t) => !t.run)))) { talk.busy = false; arrived(); return; }
    talk.posted = true;
    const stream = talk.stream = new AbortController();
    let failure: Refused | null = null, ended = false;
    try {
      const res = await this.deps.fetch(`${BASE}/send`, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ message_id: talk.id, text: talk.text, ...(talk.files.length ? { files: talk.files.map((f) => f.id) } : {}) }), signal: stream.signal });
      this.setClock(res);
      if (!res.ok || !res.body) throw refusedBy(await res.json().catch(() => null));
      await this.read(res.body, stream, (e) => {
        if (e.event === 'end') { ended = true; return; }
        if (e.event === 'error') throw refusedBy(e);
        if (e.event === 'accepted') {
          talk.run = String(e.run);
          talk.fresh = true;
          if (this.kept?.id === talk.id) this.kept = null;
          arrived();
        }
        this.heard(talk, e);
      });
      if (!ended) throw new Refused('lost');
    } catch (e) { failure = codeOf(e); }
    talk.stream = null;
    talk.busy = false;
    arrived();
    if (this.closed || !this.going().includes(talk)) return;
    if (failure) await this.after(failure, talk); else await this.done(talk);
  }

  /** Something on the line of one message. Before its turn it is kept; that there is something at all can mean that the turn has come. */
  private heard(talk: Talk, e: Record<string, unknown>): void {
    if (e.event === 'alive') return;
    if (talk.taking && e.event === 'reply' && e.result === 'stopped' && !String(e.text).trim()) { talk.unread = true; return; }
    if (talk === this.now) { this.hear(e); return; }
    if (e.event === 'accepted') { this.tellWaiting(); return; }
    talk.early.push(e);
    if (this.now?.stream || talk.asked || talk.taking || e.event === 'asleep') return; // she can sleep before she begins
    talk.asked = true;
    void this.refresh(true);
  }
  /** Its line has said everything. */
  private async done(talk: Talk): Promise<void> {
    talk.over = true;
    if (!talk.unread) { if (talk === this.now) await this.finish(); return; }
    if (talk === this.now) {
      this.now = null;
      this.talks.unshift(talk);
      this.set({ live: null, card: null, lines: this.state.lines.filter((l) => l.id !== talk.id) });
    }
    await this.takenBack(talk);
    if (!this.closed && !this.now && !this.state.live) await this.finish();
  }
  /** What came before its turn, in its order. */
  private async catchUp(talk: Talk): Promise<void> {
    for (const e of talk.early.splice(0)) if (e.event !== 'asleep' || Date.parse(String(e.until)) > this.deps.now() + this.skew) this.hear(e);
    if (talk.over) await this.finish();
  }
  /** She is done with one. */
  private async finish(): Promise<void> {
    this.now = null;
    this.set({ live: null, card: null });
    if (await this.next()) return;
    const ms = Math.min(this.owedMs(), this.gap ? 2000 : Infinity);
    if (ms === 0) await this.refresh(true); else if (ms < Infinity) this.again(ms);
  }
  /** The next one that waits, if there is one. */
  private async next(): Promise<boolean> {
    const talk = this.talks.find((t) => !t.unread);
    if (!talk) return false;
    this.talks = this.talks.filter((t) => t !== talk);
    this.hush();
    this.begin(talk);
    this.tellWaiting();
    if (talk.stream || talk.over) { await this.catchUp(talk); return true; }
    if (!talk.run) { this.sendRest(); return true; }
    // She has it, but its line is gone.
    this.set({ live: newLive({ run: talk.run, attached: false }) });
    this.gap = true;
    await this.refresh(true);
    return true;
  }
  /** What hasn't left, or nobody knows whether it arrived. The same number again is never said twice, and tells which run it is. */
  private sendRest(): void { for (const t of this.going()) if (!t.run && !t.busy && !t.over) void this.carry(t); }

  /** What a broken or refused answer means for his message. */
  private async after({ code, retryAfter, run }: Refused, talk: Talk): Promise<void> {
    const has = !!talk.run || code === 'already_sent', lost = code === 'lost' || code === 'update';
    if (has) { talk.run ??= run; if (this.kept?.id === talk.id) this.kept = null; }
    if (talk !== this.now && (has || lost)) {
      // It waits on. When its turn comes, or she is asked again, it is found by its run, or goes once more under the same number.
      if (talk.taking) { await this.takenBack(talk); return; }
      this.tellWaiting();
      if (!this.now?.stream) await this.refresh(true);
      return;
    }
    this.polls = 0;
    this.fails = 0;
    if (has || lost) {
      // She has it: what she has said so far stays, and her answer is found again. Or nobody knows.
      if (has) this.gap = true; else this.unknown = { id: talk.id, text: talk.text, back: false };
      this.set({ live: { ...(this.state.live ?? newLive()), attached: false } });
      await this.refresh(true);
      return;
    }
    this.giveBack(talk, code, retryAfter);
    if (code === 'locked') { this.lock(); return; }
    if (code === 'away') this.set({ mood: 'away' });
    if (this.now || this.state.live || await this.next()) return;
    // Sending called off the wait for an earlier answer.
    const ms = Math.min(this.owedMs(), code === 'away' ? AWAY_MS : Infinity, this.gap ? 2000 : Infinity);
    if (ms < Infinity) this.again(ms);
  }

  /** His words go back into the box, before anything he has typed since, and with them what would have followed and hasn't left yet. */
  private giveBack(mine: { id: string; text: string }, code: Code, retryAfter: number | null = null): void {
    const back = [...this.going().filter((t) => t.id === mine.id), ...this.talks.filter((t) => !t.posted && t.id !== mine.id)].flatMap((t) => t.files);
    const { draft, lines } = this.state;
    const first = !this.now || this.now.id === mine.id;
    const words = [mine.text, ...this.talks.filter((t) => !t.posted && t.id !== mine.id).map((t) => t.text), draft];
    this.talks = this.talks.filter((t) => t.posted && t.id !== mine.id);
    if (first) this.now = null;
    this.files.giveBack(back, code === 'not_found' || code === 'unfinished');
    this.kept = { id: mine.id, text: mine.text, files: back.map((f) => f.id).join() };
    if (this.unknown) this.unknown.back = true;
    this.set({ ...(first ? { live: null, card: null } : {}), lines: lines.filter((l) => l.id !== mine.id), draft: joined(words), note: { code, cameBack: true, retryAfter } });
    this.tellWaiting();
  }

  /** Takes back a message that still waits: she never reads it, and his words are in the box again. */
  async takeBack(id: string): Promise<void> {
    const talk = this.talks.find((t) => t.id === id);
    if (!talk || talk.taking || talk.cut || (talk.posted && !talk.run)) return;
    if (!talk.run) { this.dropTo(talk, true); return; }
    talk.taking = true;
    this.set({ note: null });
    this.tellWaiting();
    try {
      await this.ask('POST', '/stop', { run: talk.run });
      if (!talk.stream && this.talks.includes(talk)) await this.takenBack(talk);
    } catch (e) {
      const { code, retryAfter } = codeOf(e);
      talk.taking = false;
      if (!this.talks.includes(talk)) return;
      this.tellWaiting();
      if (code !== 'not_found') this.set({ note: { code, cameBack: false, retryAfter } });
      else if (talk.over && !this.now?.stream) await this.refresh(true); // it is over; what became of it is in the history
    }
  }
  /** She was told to leave it. Had she begun after all, it is in the history, and stays there. */
  private async takenBack(talk: Talk): Promise<void> {
    let begun = false;
    try {
      const { messages } = await this.ask<HistoryPage>('GET', `/history?limit=${PAGE}`);
      const times = (all: Line[]) => all.filter((l) => isIt(l, { ...talk, id: '' })).length;
      begun = times(messages.map(said)) > times(this.state.lines);
    } catch { /* not to be had: his words back in the box can't hurt, she has stopped either way */ }
    if (this.closed || !this.talks.includes(talk)) return;
    this.dropTo(talk, !begun);
    if (begun) { this.gap = true; if (!this.now?.stream) await this.refresh(true); }
  }
  private dropTo(talk: Talk, box: boolean): void {
    this.talks = this.talks.filter((t) => t !== talk);
    if (box) this.files.giveBack(talk.files, talk.posted);
    if (box) this.set({ draft: joined([talk.text, this.state.draft]) }); // sent again it is a new message: her door remembers the number of this one
    this.tellWaiting();
  }

  private async read(body: ReadableStream<Uint8Array>, stream: AbortController, tell: (e: Record<string, unknown>) => void): Promise<void> {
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
        for (const event of framesOf(buffer)) tell(event);
      }
    } finally { quiet(); }
  }

  private hear(e: Record<string, unknown>): void {
    const live = this.state.live ?? newLive();
    switch (e.event) {
      case 'accepted': this.set({ mood: 'answering', live: { ...live, run: String(e.run) } }); return;
      case 'asleep': this.set({ mood: 'asleep', wakes: String(e.until), live: { ...live, asleepUntil: String(e.until) } }); return;
      case 'text': this.set({ mood: 'answering', live: { ...live, began: true, text: live.text + String(e.add), tool: null, asleepUntil: null } }); return;
      case 'aside': this.set({ mood: 'answering', live: { ...live, began: true, aside: String(e.text), asleepUntil: null } }); return;
      case 'tool': this.set({ mood: 'answering', live: { ...live, began: true, tool: e.state === 'started' ? String(e.name) : null, asleepUntil: null } }); return;
      case 'approval': this.show(e as unknown as Card); return;
      case 'approval_over': this.decided(String(e.request), e.result as Outcome); return;
      case 'reply': {
        const line = replyOf(e, this.deps.now());
        const mine = [...this.state.lines].reverse().find((l): l is Said => l.kind === 'said' && l.who === 'him');
        if (mine) this.owe(mine, line);
        // The history can have been quicker.
        const last = this.state.lines.at(-1);
        const seen = last?.kind === 'said' && last.who === 'novie' && !last.result && last.text.trim() === line.text.trim() ? this.state.lines.slice(0, -1) : this.state.lines;
        this.set({ mood: line.why === 'kept' || line.why === 'away' ? 'away' : 'awake', live: null, card: null, lines: [...seen, line] });
        return;
      }
      default: // `alive`, or something newer than this page
    }
  }

  /** An answer that failed is remembered with his message. */
  private owe(mine: Said, line: Said): void {
    const { why } = line;
    if (why) this.owed.push({ mine, line, since: Date.parse(mine.at) + this.skew, looks: why === 'kept' || why === 'away' ? LOOKS[why] : 0, kept: why === 'kept' });
  }

  async stop(): Promise<void> {
    const live = this.state.live;
    if (!live?.run || live.stopping) return;
    this.set({ live: { ...live, stopping: true }, note: null });
    try { await this.ask('POST', '/stop', { run: live.run }); if (!this.now?.stream) await this.refresh(false); } catch (e) {
      const { code, retryAfter } = codeOf(e);
      if (!this.state.live) return;
      if (code === 'not_found') { this.set({ live: { ...this.state.live, stopping: false, run: null } }); if (!this.now?.stream) await this.refresh(true); return; }
      this.set({ live: { ...this.state.live, stopping: false }, note: { code, cameBack: false, retryAfter } });
    }
  }

  /** Ends everything of hers that runs, here and in her other chats: what still goes on, or why nobody can say. */
  async stopAll(): Promise<{ runs: number | null; left: Place[] } | Code> {
    try {
      const { runs, left } = await this.ask<{ runs: number | null; left: { where: Place }[] }>('POST', '/stop_all', {});
      if (!this.now?.stream) void this.refresh(true);
      return { runs, left: left.map((l) => l.where) };
    } catch (e) { return codeOf(e).code; }
  }

  /** A picture that can't be fetched any more: her door may have been restarted, and the history then has new names for them. Once for each. */
  pictureGone(picture: string): void {
    if (this.gone.has(picture) || this.now?.stream) return;
    this.gone.add(picture);
    void this.refresh(true);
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
      await this.ask('POST', '/approval', { step: 'answer', ...which, ...touch });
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

interface Status { unlocked: boolean; novie?: Mood; wakes?: string | null; runs?: string[]; approval?: Card | null; doing?: Doing | null;
  waiting?: { run: string; message_id: string; since: number; why: 'behind' | 'asleep' | 'kept'; text: string; cut: boolean }[] | null }
interface HistoryPage { messages: { message: string; at: string; who: 'him' | 'novie'; text: string; cut: boolean; pictures: number; files?: string[]; shown?: Shown[] }[]; older: string | null }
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
/** `at` on this device's clock, `since` on the server's. */
const aTalk = (id: string, text: string, at: number, since: number): Talk => ({
  id, text, cut: false, line: { kind: 'said', id, who: 'him', at: new Date(at).toISOString(), text, cut: false, pictures: 0, files: [], shown: [] }, since, files: [],
  run: null, posted: false, busy: false, stream: null, early: [], over: false, taking: false, unread: false, fresh: false, asked: false,
});
/** Her whole answer as a line. At her step limit she stopped by herself and summed up: that is her answer, not a fault. */
function replyOf(e: Record<string, unknown>, now: number): Said {
  const limit = e.result === 'failed' && e.code === 'limit';
  const result = !limit ? e.result as 'completed' | 'stopped' | 'failed' : String(e.text).trim() ? 'completed' : 'stopped';
  return { kind: 'said', id: `reply-${String(e.run)}`, who: 'novie', at: new Date(now).toISOString(), text: String(e.text), cut: e.cut === true, pictures: Number(e.pictures) || 0, files: [], shown: Array.isArray(e.shown) ? e.shown as Shown[] : [], result, why: result === 'failed' ? failedBy(e.code) : undefined };
}
/** Whether a line is this message of his. The history has its own id for it, and its clock is another one, so a minute is allowed for. */
const isIt = (l: Line, mine: { id: string; text: string; since: number }): boolean =>
  l.id === mine.id || (l.kind === 'said' && l.who === 'him' && l.text.trim() === mine.text.trim() && Date.parse(l.at) > mine.since - 60_000);
const joined = (words: string[]): string => words.filter((w) => w.trim()).join('\n\n');
const said = (m: HistoryPage['messages'][number]): Said => ({ kind: 'said', id: m.message, who: m.who, at: m.at, text: m.text, cut: m.cut, pictures: m.pictures, files: m.files ?? [], shown: m.shown ?? [] });

let current: NovieTab | null = null;
/** What he had written when his session ran out, until he is signed in again: in this page's memory only, and for him only. */
let unsent: Unsent | null = null;
/** The one chat of this account in this tab. It stays when he looks at another page, and goes with the account. */
export function novieTabOf(userId: string): NovieTab {
  if (current?.userId !== userId) {
    current?.close();
    current = new NovieTab(userId, undefined, unsent?.userId === userId ? unsent : null);
    unsent = null;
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
