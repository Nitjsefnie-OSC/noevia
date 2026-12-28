// The Agents tab as a chat with Novie: what the page knows and does (server: rs/bins/noevia-server/src/novie_tab.rs, docs/novie-tab.md).
//
// Everything said here lives in this object, in this tab's memory, and is gone with a reload: no draft store of the app, no title, no notification, no line in
// the console. Written down is that he has read the sentence about the passkey (HEARD), and his own words that she doesn't have: a hint in the middle of an
// answer until she has read it, and his draft (shared/novie-hints.ts). Never a word of hers.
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
//
// Or he tells her something in the middle of an answer (`told`): she reads it after the step she is at, and nothing is broken off. Whatever becomes of it, its
// words are somewhere he sees them: in the talk, among what waits, or in the box again.
import { useEffect, useMemo, useSyncExternalStore } from 'react';
import { apiFetch } from '../../shared/api';
import { dropHint, keepDraft, keepFiles, keepHint, keptDraft, keptFiles, keptHints, leftDraft, leftFiles, thisTab, type KeptDraft } from '../../shared/novie-hints';
import { safeLocal } from '../../shared/safe-storage';
import type { Heard, HearWhy } from './hearing';
import { NovieFiles, realFileDeps, withHer, type Attached, type FileDeps, type Held } from './novie-files';
import { registerNovieClearer } from './streaming-state';
import { tellHer } from './novie-mood';
import { NovieKeys, thisDevice } from './novie-keys';
import { clearActiveNovieThings, NovieThingsStore, novieThingsOf, thingRevsOf, thingsOf, type ThingRef } from './novie-things';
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
const validIso = (v: unknown): string | null => (typeof v === 'string' && v.trim() && Number.isFinite(Date.parse(v)) ? v : null);
const futureIso = (v: unknown, nowMs: number): string | null => {
  const iso = validIso(v);
  return iso && Date.parse(iso) > nowMs ? iso : null;
};
/** Her door takes five at once: the one she is at, and what waits behind it. */
export const MOST = 5;
/** Of a hint she hasn't read her door tells other devices 4 KB. A longer one would come back there without its end, so it can't be told now: it waits as a message. */
const HINT_BYTES = 4096;
export const tooLongForNow = (text: string): boolean => text.length > HINT_BYTES / 4 && new TextEncoder().encode(text.trim()).length > HINT_BYTES;
/** How often she is asked how she is while nothing else asks. The menus forget what is older (novie-mood.ts). */
const LOOK_MS = 120_000;
/** And while he looks at her page: what she does elsewhere is never older than that. So many looks go by when she isn't at anything. */
const GLANCE_MS = 5_000, AWAKE_MS = 20_000;
/** And while he looks at another page: the dot at her name says that she has written to him first. */
const PASSING_MS = 60_000;
/** What she does elsewhere is not shown any more when the last look that got an answer is older than this, and how she is when nothing was heard for that long. */
const DOING_MS = 9_000, KNOWN_MS = 180_000;
/** How often the page looks for an answer that she keeps (an hour), or may still give (about four minutes). */
const LOOKS = { kept: 120, away: 12 } as const;
const HEARD = 'noevia.v2.novieTab.heard.';
/** Two minutes of sound are 4 MB, and a phone on the road is slow. The server itself waits 20 seconds at most for the words. */
const HEAR_MS = 120_000;
const HEAR_WHY: Record<string, HearWhy> = { too_long: 'too_long', bad_request: 'broken', busy: 'busy', no_room: 'no_room', broken: 'broken' };
const PAGE = 50;
/** How many pages are fetched to join new messages to the ones he has loaded. */
const BETWEEN = 4;
/** How far back the way to earlier messages is looked for after a restart of her door, in pages of 100. */
const AGAIN = 20;

/** Why something did not work: the server's codes, `lost` for a line that broke or never came up, `cancelled` for a passkey window that was closed, `not_now` for one that was not opened. */
export type Code = 'bad_request' | 'too_large' | 'locked' | 'touch_refused' | 'challenge_over' | 'not_found' | 'approval_over' | 'already_sent' | 'too_many'
  | 'away' | 'door_failed' | 'lost' | 'update' | 'cancelled' | 'no_passkey' | 'not_now' | 'full' | 'not_read' | 'unfinished' | 'no_older' | 'busy' | 'wrong_number' | 'key_known' | 'keys_full';
export type Mood = 'awake' | 'answering' | 'asleep' | 'away';
/** Why an answer of hers failed. `kept`: she has the message and answers later, so it is never to be sent again; the page makes `back` of it once she is there
 *  again, and `silent` when nothing has come for an hour. `away`: she may have it and still answer; `gone` is what becomes of that when nothing has come. */
export type Failed = 'kept' | 'back' | 'silent' | 'away' | 'gone' | 'model' | 'too_long' | 'door' | 'failed';
export type Outcome = 'once' | 'deny' | 'expired' | 'stopped';

export interface Card { run: string; request: string; generation: number; command: string; reason: string; choices: ('once' | 'deny')[]; expires: string }
/** All of what is asked. Other words are another question, also under the same number. */
export const questionOf = (c: Card): string => JSON.stringify([c.run, c.request, c.generation, c.command, c.reason, c.choices]);
/** A picture in this talk (server: novie_tab.rs, `picture`). What it is, its first bytes have said. */
export interface Shown { picture: string; type: 'image/png' | 'image/jpeg' | 'image/webp' | 'image/gif'; size: number }
export type Line =
  | { kind: 'said'; id: string; who: 'him' | 'novie'; at: string; text: string; cut: boolean; pictures: number; /** Those of them that can be fetched, by the ids her door gave them. */ shown?: Shown[]; /** Live things attached to her message (at most 4). */ things?: ThingRef[]; /** The names of what went with it, pictures left out. */ files?: string[]; /** His own pictures, small, until the history has them. */ previews?: string[]; /** She began it herself: it answers nothing he wrote. */ began?: true; result?: 'completed' | 'stopped' | 'failed'; why?: Failed; /** A hint she read when she was stopped: she has it with his next message. */ next?: boolean }
  | { kind: 'answered'; id: string; outcome: Outcome };
type Said = Extract<Line, { kind: 'said' }>;
export interface Live { run: string | null; text: string; aside: string; tool: string | null; asleepUntil: string | null; /** Whether she had started on it, so she goes on rather than begins when she wakes. null: found again, and nobody says. */ began: boolean | null; stopping: boolean; /** Read from her line; otherwise found again and asked after. */ attached: boolean; /** The connection is gone; she is asked after as soon as it is back. */ lost: boolean }

/** A message of his that she hasn't begun on. `run` is there once she has it; from then on it can be taken back. */
export interface Waiting { id: string; text: string; run: string | null; taking: boolean; files: string[]; previews: string[]; /** Her door gave only its beginning, so it can't come back into the box whole. */ cut: boolean }

/** Something he has told her in the middle of an answer. `step`: she reads it after the step she is at. `thought`: she is in one long thought, so it waits for the next
 *  step or the end. `asking`: the line broke, and it is being found out whether she has it. */
export interface Told { id: string; text: string; how: 'going' | 'step' | 'thought' | 'read' | 'asking'; /** She has gone on since she read it. */ used: boolean; cut: boolean }

/** What she is up to. `own`: something of her own; what, only in her own words. `words` are hers, `step` is where she is now, `thread` his chat with her. An older door says less. */
export interface Doing {
  kind: 'here' | 'elsewhere' | 'own' | 'night'; words: string | null; done: number | null; of: number | null; since: number | null;
  step: 'planning' | 'memory' | 'reading' | 'looking' | 'listening' | 'searching' | 'browsing' | 'writing' | 'drawing' | 'terminal' | 'screen' | 'helping' | 'asking' | 'tool' | 'thinking' | null;
  where: 't3' | 'phone' | 'terminal' | 'tab' | null; thread: string | null;
}

export interface NovieState {
  at: 'checking' | 'locked' | 'open' | 'unreachable';
  why: Code | null;
  mood: Mood;
  wakes: string | null;
  /** Set ONLY by a fresh `status` message with `novie: 'away'` and a future `wakes`. Cleared on every other path to `away`/loss/lock. */
  awayUntil: string | null;
  lines: Line[];
  older: string | null;
  loadingOlder: boolean;
  /** He has gone back as far as this chat goes. */
  begins: boolean;
  /** As she was at the last look; null when nobody knows. */
  doing: Doing | null;
  live: Live | null;
  /** What goes with his next message, and whether her door takes files at all. */
  files: Attached[];
  takesFiles: boolean;
  /** She can be told something in the middle of an answer. Not with an older door, and then there is no button for it. */
  steers: boolean;
  told: Told[];
  waiting: Waiting[];
  /** What he took back last without wanting it in the box: one press still brings it there. */
  tookBack: string | null;
  /** What she wrote first and he hasn't seen, by id. */
  unread: string[];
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
  note: { code: Code; cameBack: boolean; retryAfter: number | null; /** Another device sent it, and only its beginning is here. */ cut?: boolean; /** Files that he has to choose again. */ names?: string[] } | null;
}

export interface Deps {
  fetch: (path: string, init?: RequestInit) => Promise<Response>;
  /** Opens the passkey window. */
  touch: (options: unknown) => Promise<unknown>;
  /** Makes a passkey on this device (novie-keys.ts). */
  make: (options: unknown) => Promise<unknown>;
  uuid: () => string;
  /** The name of this browser tab, the same after a reload. */
  tab: () => string;
  now: () => number;
  later: (fn: () => void, ms: number) => () => void;
  visible: () => boolean;
  files?: FileDeps;
  /** The moment right after loading: `take` is true once, `still` as long as it lasts, in view and with the focus. */
  opening: { take: () => boolean; still: () => boolean };
}

const realDeps: Deps = {
  fetch: (path, init) => apiFetch(path, init),
  touch: async (options) => (await import('@simplewebauthn/browser')).startAuthentication({ optionsJSON: options as never }),
  // This device's own: the browser is asked to begin with that, not with a phone beside it.
  make: async (options) => (await import('@simplewebauthn/browser')).startRegistration({ optionsJSON: { ...(options as object), hints: ['client-device'] } as never }),
  uuid: () => crypto.randomUUID(),
  tab: thisTab,
  now: () => Date.now(),
  later: (fn, ms) => { const timer = setTimeout(fn, ms); return () => clearTimeout(timer); },
  visible: () => typeof document === 'undefined' || document.visibilityState === 'visible',
  files: realFileDeps,
  opening: { take: takeOpening, still: stillOpening },
};

class Refused extends Error {
  constructor(readonly code: Code, readonly retryAfter: number | null = null, readonly run: string | null = null, readonly left: number | null = null) { super(code); }
}

const CODES = new Set<string>(['bad_request', 'too_large', 'locked', 'touch_refused', 'challenge_over', 'not_found', 'approval_over', 'already_sent', 'too_many', 'away', 'door_failed', 'lost', 'update', 'not_read', 'unfinished', 'busy', 'wrong_number', 'key_known', 'keys_full']);
const refusedBy = (body: unknown): Refused => {
  const b = (body ?? {}) as { code?: unknown; retry_after?: unknown; run?: unknown; left?: unknown };
  return new Refused(typeof b.code === 'string' && CODES.has(b.code) ? b.code as Code : 'door_failed', typeof b.retry_after === 'number' ? b.retry_after : null, typeof b.run === 'string' ? b.run : null, typeof b.left === 'number' ? b.left : null);
};
const codeOf = (e: unknown): Refused => (e instanceof Refused ? e : new Refused('lost'));

/** A message of his whose answer failed. `looks`: how often this page still looks for the answer. */
interface Owed { mine: Said; line: Said; since: number; looks: number; kept: boolean }

/** One message of his and the line her answer comes on. */
interface Talk {
  id: string; text: string; cut: boolean; line: Said; since: number; files: Held[]; /** Which one it was on this page: two can be written in the same moment. */ nth: number;
  run: string | null;
  /** The mark of the last one she had begun when he wrote this. */ after?: string;
  /** It has left this page, whether or not it arrived. */ posted: boolean;
  /** It is about to leave or its line is open. */ busy: boolean;
  stream: AbortController | null;
  /** What came before its turn. */ early: Record<string, unknown>[];
  /** Its line has said everything. */ over: boolean;
  taking: boolean;
  toBox: boolean;
  /** Stopped before a word of hers: she may never have read it. */ unread: boolean;
  /** She got it after the last asking had begun, so that one can't know of it. */ fresh: boolean;
  /** The page has already asked because of it. */ asked: boolean;
}

/** One hint of his and the line on which it is said what became of it. */
interface Hint { id: string; text: string; line: Said; since: number; run: string; how: Told['how']; stream: AbortController | null; /** How often it was looked for and was nowhere. */ missed: number; nth: number; /** Only the beginning of it is known here. */ cut?: boolean; used?: boolean; next?: boolean; /** From what this device kept: another tab of his may be sending it this very moment. */ kept?: boolean }

/** `since`: when it left, by the server's clock. */
interface Mine { id: string; text: string; since?: number; files?: string }
interface Unsent { userId: string; draft: string; kept: Mine | null }

const START: NovieState = {
  at: 'checking', why: null, mood: 'awake', wakes: null, awayUntil: null, lines: [], older: null, loadingOlder: false, begins: false, doing: null, live: null, files: [], takesFiles: false, sent: null, steers: false, told: [], waiting: [], tookBack: null, more: 0, unread: [], card: null, cardEnds: 0, cardBusy: false, cardWhy: null,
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
  private kept: Mine | null = null;
  readonly files: NovieFiles;
  /** Pictures the history was already asked for once more. */
  private readonly refetched = new Set<string>();
  private refetching: Promise<void> | null = null;
  private now: Talk | null = null;
  private talks: Talk[] = [];
  private told: Hint[] = [];
  /** The hints she has read since his last message: in the talk they are lines like any other. */
  private had: Hint[] = [];
  /** The answer he stopped last. */
  private stopped: string | null = null;
  private hintWait: (() => void) | null = null;
  private hintTries = 0;
  /** What he took back without wanting it in the box, until he sends something. */
  private aside: Talk[] = [];
  /** What has come back into the box and still stands at its beginning. */
  private cameBack: Pick<Talk, 'text' | 'since' | 'nth'>[] = [];
  /** Until the message before has arrived. */
  private leaving: Promise<void> = Promise.resolve();
  private lastHeard = 0;
  /** Not known whether she has it. `back`: it stands in the box again meanwhile. */
  private unknown: { id: string; text: string; back: boolean; /** When it was sent. */ said?: number; /** The same, from before a reload. */ since?: number } | null = null;
  /** His draft as it is written down. */
  private written = '';
  /** What the history has said so far, without a hole, from the earliest message he has loaded. */
  private known: Said[] = [];
  /** He has loaded earlier ones. */
  private deep = false;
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
  /** The questions that are over, by their number: which one it was. */
  private readonly answered = new Map<string, string>();
  private stopping: Promise<boolean> | null = null;
  /** Her door itself said "not unlocked", and no question of hers waits. */
  private onlyLocked = false;
  /** What opens her, and adding a device to that. */
  readonly keys: NovieKeys;
  readonly things: NovieThingsStore;

  constructor(readonly userId: string, private readonly deps: Deps = realDeps, unsent: Unsent | null = null, readonly asks: Asks = UNLOCK_ASKS) {
    this.keys = new NovieKeys({
      ask: (body, keepalive) => this.ask('POST', '/key', body, keepalive), status: () => this.ask('GET', '/status'), touch: (begin) => this.touch(begin), make: (options) => deps.make(options), name: thisDevice,
      now: deps.now, clock: () => this.clock(), later: deps.later, visible: deps.visible, locked: () => this.lock(), changed: () => this.tell(), begins: () => this.set({ unlockWhy: null }),
    });
    this.things = deps === realDeps
      ? novieThingsOf(userId, () => this.lock())
      : new NovieThingsStore({ fetch: deps.fetch, later: deps.later, visible: deps.visible, now: deps.now, onLocked: () => this.lock() });
    this.files = new NovieFiles((files) => this.set({ files }), deps.files ?? realFileDeps, (come, gone) => keepFiles(userId, deps.tab(), come.map(({ id, name, size }) => ({ id: id!, name, size, at: deps.now() })), gone));
    // Told before a reload, or before the tab was closed: where it is, her door and the history say.
    const now = deps.now(), tab = deps.tab();
    this.told = keptHints(userId, now).map(({ id, text, since, run }) => ({ id, text, line: aTalk(id, text, since, since).line, since, run, nth: (written += 1), how: 'asking', stream: null, missed: 0, kept: true }));
    const files = keptFiles(userId, tab, now);
    this.files.restore(files.map((f) => ({ file: f.id, name: f.name, size: f.size })));
    if (unsent) { this.kept = unsent.kept; this.state = { ...START, draft: unsent.draft, files: this.state.files }; this.keepWords(); return; }
    const draft = keptDraft(userId, tab, now);
    if (draft) this.takeDraft(draft); else void this.takeLeft();
    if (!files.length) void this.takeLeftFiles();
  }

  private takeDraft(draft: KeptDraft): void {
    this.state = { ...this.state, draft: draft.text };
    this.written = JSON.stringify([draft.text, draft.sent?.id]);
    if (draft.sent) { const { id, text, since } = draft.sent; this.kept = { id, text, since }; this.unknown = { id, text, since, back: true }; }
  }
  /** What he left in a tab that is gone. Never over anything that stands here already. */
  private async takeLeft(): Promise<void> {
    const draft = await leftDraft(this.userId, this.deps.tab(), this.deps.now(), () => !this.closed && !this.state.draft && !this.kept && !this.going().length);
    if (!draft) return;
    this.takeDraft(draft);
    this.set({});
    // The page is open already: does she have it?
    if (draft.sent && this.state.at === 'open' && !this.asking) void this.refresh(true);
  }
  /** Files left in a tab that is gone. Never over files already in this box, and never from an open tab. */
  private async takeLeftFiles(): Promise<void> {
    const files = await leftFiles(this.userId, this.deps.tab(), this.deps.now(), () => !this.closed && this.files.count === 0);
    if (!files.length) return;
    this.files.restore(files.map((f) => ({ file: f.id, name: f.name, size: f.size })));
  }

  /** What he wrote and she does not have: the box, and a message that was on its way. */
  unsent(): Unsent | null {
    const going = this.going().filter((t) => !t.run);
    const words = joined([...this.told.filter((h) => h.how === 'going' || h.how === 'asking').map((h) => h.text), ...going.map((t) => t.text), this.state.draft]);
    return words ? { userId: this.userId, draft: words, kept: this.kept ?? (going[0] ? { id: going[0].id, text: going[0].text, since: going[0].since } : null) } : null;
  }
  private going(): Talk[] { return this.now ? [this.now, ...this.talks] : this.talks; }

  subscribe = (fn: () => void): (() => void) => { this.listeners.add(fn); return () => { this.listeners.delete(fn); }; };
  snapshot = (): NovieState => this.state;
  private set(next: Partial<NovieState>): void {
    if (this.closed) return;
    if (next.note) this.noted = this.deps.now();
    this.state = { ...this.state, ...next };
    this.keepWords();
    this.tell();
    for (const fn of [...this.listeners]) fn();
  }
  /** What he has typed and she doesn't have outlives a reload. What waits with her, her door has; a hint is kept by itself. A message that came back keeps its number for as long
   *  as it stands in the box: it can still arrive, and must not be said twice after a second reload either. */
  private keepWords(): void {
    const { draft } = this.state, { unknown, kept } = this;
    const [first, ...more] = this.going().filter((t) => !t.run && !t.taking), back = unknown?.back ? { ...unknown, since: unknown.said ?? unknown.since } : kept && (draft.trim() === kept.text || draft.startsWith(`${kept.text}\n\n`)) ? kept : null;
    const text = joined([...(first ? [first, ...more].map((t) => t.text) : []), draft]), id = first?.id ?? back?.id;
    const now = JSON.stringify([text, id]);
    if (now === this.written || (!text && !this.written)) return;
    this.written = text ? now : '';
    const since = first?.since ?? back?.since ?? this.deps.now() + this.skew;
    keepDraft(this.userId, this.deps.tab(), text ? { text, at: this.deps.now(), ...(id ? { sent: { id, text: first?.text ?? back!.text, since } } : {}) } : null);
  }
  /** What the menus may know: only what is really known. */
  private tell(): void {
    const { at, mood, live, card } = this.state;
    const running = at === 'open' && !!live?.run;
    if (this.closed) { tellHer(null); return; }
    const { keys } = this.keys.snapshot();
    tellHer({ keys: at === 'open' && keys ? { count: keys.list.length, news: this.keys.news().length > 0 } : null, showKeys: this.keys.show, wrote: at === 'open' && this.state.unread.length > 0, at, mood: at !== 'open' || mood === 'away' || !this.sure() ? null : mood === 'asleep' ? 'asleep' : 'awake', running, working: running && !live?.asleepUntil && !live?.lost && !card, asleepOver: running && !!live?.asleepUntil, stop: this.stopHer });
  }
  /** From the menus: also what waits, or she would only go on with the next one. His words are in the box again. */
  private readonly stopHer = async (): Promise<boolean> => {
    await Promise.all(this.talks.map((t) => this.takeBack(t.id)));
    const stopped = await this.stop();
    return stopped && !this.state.more && this.talks.every((t) => t.taking);
  };

  /** Forgets everything and reads no further (another account, a sign-out). She goes on by herself. */
  close(): void { if (!this.closed) keepDraft(this.userId, this.deps.tab(), null); this.closed = true; this.keys.close(); this.files.close(); this.written = ''; this.things.clear(); for (const h of this.told) dropHint(this.userId, h.id); for (const t of [...this.going(), ...this.told]) t.stream?.abort(); this.waiting?.(); this.hintWait?.(); this.state = START; this.kept = null; this.unknown = null; this.owed = []; this.now = null; this.known = []; this.deep = false; this.talks = []; this.aside = []; this.cameBack = []; this.told = []; this.had = []; this.hintWait = null; this.tell(); }

  private async ask<T>(method: 'GET' | 'POST', path: string, body?: unknown, keepalive = false): Promise<T> {
    if (this.closed) throw new Refused('lost');
    let res: Response;
    try {
      res = await this.deps.fetch(BASE + path, method === 'GET' ? { cache: 'no-store' } : { method, headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body), ...(keepalive ? { keepalive } : {}) });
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
    const lines = [...this.going(), ...this.told].filter((t) => t.stream);
    // Her line is still being read, unless this device slept through it.
    if (lines.length && this.deps.now() - this.lastHeard > QUIET_MS) { for (const t of lines) t.stream?.abort(); return; }
    if (this.now?.stream) { this.sendRest(); this.lookAfterHints(0); return; }
    this.age();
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
      if (this.closed || this.now?.stream || !this.deps.visible()) return undefined; // open() asks when the page is back
      return this.refresh(false);
    }, ms);
  }
  /** What is on its way no longer counts, and nothing is asked until somebody says so. */
  private hush(): void { this.turn += 1; this.asking = false; this.waiting?.(); this.waiting = null; }

  /** How she is, now and then: "Awake" must not stand there from hours ago. Not while something else asks or waits; the wait until she wakes doesn't count, she may wake sooner. */
  look(quiet = false): Promise<void> {
    return this.state.at === 'open' && !this.closed && !this.now?.stream && !this.asking && (!this.waiting || this.state.mood === 'asleep' || !!this.awayUntil()) && this.deps.visible() ? this.refresh(false, quiet) : Promise.resolve();
  }

  /** When she was last asked, when a look got an answer, and when the page told him something under his box. */
  private askedAt = 0;
  private looked = 0;
  private noted = 0;
  /** What she does elsewhere, as long as that is not old. By the clock: an answer that never comes, a phone that slept or a page he comes back to doesn't keep it. */
  doing(): Doing | null { return Math.abs(this.deps.now() - this.looked) <= DOING_MS ? this.state.doing : null; }
  /** Whether anybody knows how she is: a look got an answer, or her line spoke, not too long ago. */
  sure(): boolean { return Math.abs(this.deps.now() - Math.max(this.looked, this.lastHeard)) <= KNOWN_MS; }
  /** This device's clock adjusted to the server's, for comparing timestamps like `wakes`. */
  clock(): number { return this.deps.now() + this.skew; }
  /** When she is back from a planned away window (`novie: 'away'` with a future `wakes`), or null. Never reads `until` (that is his unlock). */
  awayUntil(): string | null {
    if (this.state.at !== 'open' || this.state.mood !== 'away' || this.state.live?.lost || !this.sure()) return null;
    return futureIso(this.state.awayUntil, this.clock());
  }
  private drawn = '';
  /** Draws again when something has become too old to stand there. */
  private age(): void {
    const now = `${!!this.doing()} ${this.sure()} ${!!this.awayUntil()}`;
    if (this.state.at !== 'open' || now === this.drawn) return;
    this.drawn = now;
    this.set({});
  }
  /** The same, more often while her page is in view: every few seconds while she does something elsewhere. What it says about his last message stays for a while. */
  glance(): Promise<void> {
    this.age();
    const { doing, mood, note } = this.state, busy = doing?.kind === 'elsewhere' || doing?.kind === 'own', now = this.deps.now();
    const every = !this.listeners.size ? PASSING_MS : mood === 'asleep' || this.awayUntil() ? LOOK_MS : busy ? GLANCE_MS : AWAKE_MS;
    // A new device waits five minutes at most: it is seen also while she answers, sleeps or is away.
    if (this.listeners.size && this.state.at === 'open' && now - this.askedAt >= AWAKE_MS - 500) void this.keys.glance(AWAKE_MS - 500);
    // From the asking, not from the answer: one that takes a second would let every other look go by.
    return now - this.askedAt >= every - 500 ? this.look(!!note && now - this.noted < LOOK_MS) : Promise.resolve();
  }

  /** He comes back to the app, on another page than hers (hers asks by itself): not only at the next turn of the clock. */
  back(): Promise<void> { return this.listeners.size ? Promise.resolve() : this.look(); }

  /** Asks how she is and, when there may be something new (always with `whole`), for what was said. */
  private async refresh(whole: boolean, quiet = false): Promise<void> {
    if (this.closed || this.now?.stream) return;
    this.hush();
    const turn = this.turn;
    const late = () => this.closed || this.turn !== turn;
    this.asking = true;
    this.askedAt = this.deps.now();
    for (const t of this.talks) t.fresh = false;
    this.onlyLocked = false;
    try {
      const status = await this.ask<Status>('GET', '/status');
      // What it says is as old as this answer, however long her history takes after it.
      const answered = this.deps.now();
      if (late()) return;
      if (!status.unlocked) { if (status.approval) this.show(status.approval); this.lock(); this.onlyLocked = !this.state.card && !this.state.live; return; }
      this.keys.told(status.keys);
      const runs = status.runs ?? [], [run] = runs;
      this.adopt(status.waiting ?? []);
      this.files.drops = status.files === true;
      if (status.files !== true) this.files.clear();
      const live = this.state.live;
      const followed = !!live && !run;
      const mood = status.novie ?? 'awake';
      const wakes = validIso(status.wakes);
      const awayUntil = mood === 'away' ? futureIso(wakes, answered + this.skew) : null;
      const waitingOnReturn = (mood === 'away' && !!awayUntil) || (mood === 'asleep' && !!futureIso(wakes, answered + this.skew));
      const returned = (this.state.mood === 'away' || this.state.mood === 'asleep') && mood !== this.state.mood && this.owed.length > 0;
      const page = whole || this.gap || this.unknown || returned || this.owed.some((o) => o.looks && !(waitingOnReturn && o.kept)) || this.told.some((h) => !h.stream) || this.state.at !== 'open' || !run !== !live || (run && run !== live?.run) || this.isNew(status) ? await this.ask<HistoryPage>('GET', `/history?limit=${PAGE}`) : null;
      if (late()) return;
      // A question of hers doesn't wait for more pages.
      if (page && status.approval && this.state.at === 'open') this.show(status.approval);
      const fresh = page && await this.backTo(page);
      if (late()) return;
      if (page) await this.howFar(status, page);
      if (late()) return;
      this.asking = false;
      this.fails = 0;
      const before = this.state.lines;
      this.sort(runs);
      const older = fresh ? this.join(fresh) : null;
      this.looked = answered;
      this.set({ at: 'open', why: null, mood, wakes, awayUntil, doing: status.doing ?? null, takesFiles: status.files === true, steers: status.steer === true, ...(quiet || this.state.note?.cameBack ? {} : { note: null }), ...(fresh ? { lines: this.marked(this.withMine(this.withOwed(this.known, !!older, mood !== 'away', waitingOnReturn))), older, begins: !older && this.deep } : {}) });
      this.drawn = `${!!this.doing()} ${this.sure()} ${!!this.awayUntil()}`;
      if (fresh) { this.gap = false; this.settle(before, !!run); this.sortHints(status, this.known); }
      this.wroteFirst(status);
      this.things.syncStatus(thingRevsOf(status.things));
      this.show(status.approval ?? null);
      const now = this.now as Talk | null; // `sort` may have found it
      // Whether she had started before she fell asleep: her door lists what she hasn't read. An older one doesn't, and then only a page knows that was there.
      const same = live?.run === run ? live : null;
      const began = status.waiting ? !status.waiting.some((w) => w.run === run) : same?.began || same?.asleepUntil ? same.began : null;
      this.set({ live: run ? { ...(same ?? newLive({ run })), began, attached: !!now?.stream, lost: false, tool: null, asleepUntil: mood === 'asleep' ? wakes : null } : null });
      // Her last words can take a moment to reach the history.
      const end = this.state.lines.filter((l) => l.kind !== 'said' || !l.began).at(-1), missing = followed && end?.kind === 'said' && end.who === 'him' && !end.next;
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
      this.set({ doing: null });
      const first = this.fails === 0;
      this.fails += 1;
      if (this.unknown && !this.unknown.back) this.giveBack(this.unknown, code, retryAfter);
      if (this.state.at !== 'open') this.set({ at: 'unreachable', why: code, awayUntil: null });
      else if (this.state.live) { this.gap = true; this.set({ awayUntil: null, live: { ...this.state.live, attached: false, lost: true } }); }
      else { this.set({ mood: 'away', wakes: null, awayUntil: null }); if (first && !this.unknown) this.set({ note: { code, cameBack: false, retryAfter } }); }
      if (code !== 'update') this.again(RETRY_MS[Math.min(this.fails, RETRY_MS.length) - 1]!);
    }
  }

  /** The newest page of the history and, if it doesn't reach what he has loaded, the ones before it. More has been said than a few pages hold: then only the
   *  newest, and he starts there again. A page that doesn't come is a line that broke: nothing changes, and it is tried again. */
  private async backTo(page: HistoryPage): Promise<{ news: Said[]; older: string | null }> {
    let { older } = page, news = page.messages.map(said);
    for (let more = 0; more < BETWEEN && older && this.deep && news[0] && indexOf(this.known, news[0]) === -1; more += 1) {
      const between = await this.ask<HistoryPage>('GET', `/history?limit=${PAGE}&before=${encodeURIComponent(older)}`).catch((e) => { throw codeOf(e).code === 'not_found' ? new Refused('lost') : e; });
      news = [...between.messages.map(said), ...news];
      ({ older } = between);
    }
    return { news, older };
  }
  /** Joined to what is on this page already: what he has loaded stays, and what is new comes after it. Where the two don't meet for certain only the new is left, so there is
   *  never a hole that looks like none. All of it changes in one moment, and gives the way to earlier ones that belongs to it. */
  private join({ news, older }: { news: Said[]; older: string | null }): string | null {
    // With nothing before it, it is the whole history: what isn't in it has moved or gone.
    const at = news[0] && older ? indexOf(this.known, news[0]) : -1;
    if (at > 0) { this.known = [...this.known.slice(0, at), ...news]; return this.state.older; }
    this.known = news;
    this.deep = false;
    return older;
  }
  /** Her door forgets its marks when it starts again, and he is still unlocked. The way back to the earliest message on this page is looked for from the newest one. */
  private async before(first: Said): Promise<{ more: Said[]; older: string | null } | null> {
    let mark = '';
    for (let n = 0; n < AGAIN; n += 1) {
      const { messages, older } = await this.ask<HistoryPage>('GET', `/history?limit=100${mark && `&before=${encodeURIComponent(mark)}`}`);
      if (mark && !messages.length) throw new Refused('no_older');
      const rows = messages.map(said), at = indexOf(rows, first);
      if (at > 0 || (at === 0 && !older)) return { more: rows.slice(0, at), older };
      if (!older) return null;
      // The earliest one stands first on this page: what he wants begins right before it.
      if (at === 0) { const next = await this.ask<HistoryPage>('GET', `/history?limit=${PAGE}&before=${encodeURIComponent(older)}`); if (!next.messages.length) throw new Refused('no_older'); return { more: next.messages.map(said), older: next.older }; }
      mark = older;
    }
    return null;
  }

  /** What her door says of his messages that she hasn't read: after a reload, or on another device, the page has their words from there. */
  private adopt(waiting: NonNullable<Status['waiting']>): void {
    for (const { run, message_id: id, since, why, text, cut, files } of waiting) {
      const mine = this.going().find((t) => t.id === id);
      if (mine) { mine.run ??= run; continue; }
      const talk = { ...aTalk(id, text, since - this.skew, since), run, posted: true, cut, files: (files ?? []).map(withHer) };
      talk.line.cut = cut;
      if (talk.files.length) talk.line.files = talk.files.map((f) => f.name);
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
  private tellWaiting(): void { this.set({ waiting: this.talks.map(({ id, text, run, taking, cut, line }) => ({ id, text, run, taking, cut, files: line.files ?? [], previews: line.previews ?? [] })) }); }
  /** The message she is at, when the history doesn't have it yet. */
  private withMine(lines: Line[]): Line[] {
    const { now } = this, hints = [...this.told, ...this.had];
    const last = [...lines].reverse().find((l) => l.kind === 'said' && l.who === 'him' && !hints.some((h) => isIt(l, h)));
    return !now || (last && isIt(last, now)) ? lines : [...lines, now.line];
  }

  private marked(lines: Line[]): Line[] {
    return lines.map((l) => (l.kind === 'said' && !l.next && this.had.some((h) => h.next && isIt(l, h)) ? { ...l, next: true } : l));
  }

  /** When to ask next: soon while she is at it, when she wakes, now and then while she is not there, and otherwise not at all. */
  private askLater(running: boolean, missing: boolean): void {
    const { mood, wakes, awayUntil } = this.state;
    const target = mood === 'asleep' ? wakes : mood === 'away' ? awayUntil : null;
    const left = target ? Date.parse(target) - this.clock() : NaN;
    if (running && (mood !== 'asleep' || this.state.live?.stopping)) { this.again(this.polls < 10 ? 2000 : 5000); this.polls += 1; }
    else if (mood === 'asleep') this.again(running ? Math.min(Math.max(left + 1000, 5000) || 60_000, 60_000) : left > 0 ? Math.min(left + 2000, AN_HOUR) : AWAY_MS);
    else if (missing && this.polls < 13) { this.again(2000); this.polls += 1; }
    else { const ms = Math.min(this.owedMs(), mood === 'away' ? (left > 0 ? Math.min(left + 2000, AN_HOUR) : AWAY_MS) : Infinity); if (ms < Infinity) this.again(ms); }
  }

  /** What ended badly stays in its place until she has answered it: the history doesn't say that it failed, and a message she keeps may not be in it yet. */
  private withOwed(history: Said[], more: boolean, there: boolean, waitingOnReturn = false): Line[] {
    const lines: Line[] = [...history], found = new Set<string>();
    this.owed = this.owed.filter((o) => {
      // It must not say that she is away when she is long there, or that an answer is coming when none has come for an hour.
      // While she is due back from a planned away/sleep window, the looks for a message she keeps don't burn down yet (the hour counts from her return at the earliest). Where only the line broke, it is looked for as ever.
      if (there && o.line.why === 'kept') o.line = { ...o.line, why: 'back' };
      if (o.looks && !(waitingOnReturn && o.kept)) { o.looks -= 1; if (!o.looks) o.line = { ...o.line, why: o.kept ? 'silent' : 'gone' }; }
      const at = history.findIndex((l) => !found.has(l.id) && isIt(l, { id: o.mine.id, text: o.mine.text, since: o.since }));
      if (at === -1) {
        const after = lines.findIndex((l) => l.kind === 'said' && Date.parse(l.at) > o.since);
        if (after !== 0 || !more) lines.splice(after === -1 ? lines.length : after, 0, o.mine, o.line);
        return true;
      }
      // What she begins herself answers nothing.
      const mine = history[at]!, next = history.slice(at + 1).find((l) => !l.began);
      found.add(mine.id);
      const half = !!o.line.text && next?.who === 'novie' && next.text.trim() === o.line.text.trim();
      if ((next?.who === 'novie' && !half) || (o.kept && allAnswered(history, mine))) return false;
      if (half) lines.splice(lines.indexOf(next!), 1);
      lines.splice(lines.indexOf(mine) + 1, 0, o.line);
      return true;
    });
    return lines;
  }
  /** When to look for an answer that is still to come: at once, in a while, or never. */
  private owedMs(): number {
    const plannedWait = !!this.awayUntil() || (this.state.mood === 'asleep' && !!futureIso(this.state.wakes, this.clock()));
    return Math.min(Infinity, ...this.owed.filter((o) => o.looks).map((o) => {
      if (o.kept) return plannedWait ? Infinity : AWAY_MS;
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
    // From before a reload there is nothing to compare with: then it counts when it was said.
    const arrived = mine.since === undefined ? running || times(this.state.lines) > times(before) : this.going().some((t) => t.id === mine.id) || this.state.lines.some((l) => isIt(l, { ...mine, since: mine.since! }));
    if (!arrived) { if (!mine.back) this.giveBack(mine, 'lost'); return; }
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
    this.keys.locked();
    this.things.clear();
    if (this.unknown && !this.unknown.back) this.giveBack(this.unknown, 'locked');
    if (!this.state.live?.attached) { this.known = []; this.deep = false; }
    this.set({ at: 'locked', doing: null, awayUntil: null, note: null, unread: [], ...(this.state.live?.attached ? {} : { live: null, lines: [], older: null, begins: false }) });
  }

  // ── What she writes first ────────────────────────────────────────────────────────────────

  /** Messages of hers that answer nothing and that he hasn't seen, as far as this page knows, with the mark that says which is newer. */
  private news = new Map<string, string>();
  /** Those he has had before him here. Her door is told, and it may not know yet. */
  private viewed = new Set<string>();
  /** How far he has seen in this chat, as her door last said. Empty: not known. */
  private seenTo = '';
  private chat: string | null = null;
  /** Looked for in the history already, so that one that isn't there is not looked for with every glance. */
  private sought: string | null = null;
  private telling = false;

  /** She has written something that this page doesn't have. */
  private isNew({ began }: Status): boolean {
    if (!began || began.message === this.sought || this.known.some((l) => l.id === began.message)) return false;
    this.sought = began.message;
    return true;
  }
  /** Another chat is open there: what was new or seen in the one before counts no more. */
  private inChat(chat: string | null): void { if (chat !== this.chat) { this.news.clear(); this.viewed.clear(); this.seenTo = ''; this.chat = chat; } }
  /** Without the field nobody can say just now: what the page knows stays. An answer that was asked for before he saw it still calls it new: what he has seen stays seen. */
  private wroteFirst({ began, chat }: Status): void {
    if (began === undefined) return;
    this.inChat(chat ?? null);
    if (!began) this.news.clear();
    else if (began.seen) this.forget(began.mark);
    else if (began.mark > this.seenTo) {
      this.news.set(began.message, began.mark);
      // Her door names only the newest. The ones before it count too: he must not have "seen" a long one because a short one came after it. Their time is told to the second.
      const to = Math.floor(Number(this.seenTo) / 1000) * 1000;
      if (this.seenTo) for (const l of this.known) if (l.began && !this.news.has(l.id) && Date.parse(l.at) > to) this.news.set(l.id, String(Math.min(Date.parse(l.at) + 999, Number(began.mark) - 1)).padStart(13, '0'));
    }
    this.tellUnread();
    void this.tellSeen();
  }
  /** There are several, and this page doesn't know how far he has seen: her door says it when it is told of the very first moment, which changes nothing there. */
  private async howFar({ began, chat }: Status, page: HistoryPage): Promise<void> {
    if (!began || began.seen || (this.seenTo && this.chat === (chat ?? null)) || !page.messages.some((m) => m.began && m.message !== began.message)) return;
    try {
      const { mark } = await this.ask<{ mark: string }>('POST', '/seen', { mark: '0000000000001', ...(chat ? { chat } : {}) });
      this.inChat(chat ?? null);
      this.forget(mark); // he can have seen more meanwhile
    } catch { /* then only the newest counts as new */ }
  }
  /** Seen up to here, the older ones too. */
  private forget(upTo: string): void {
    if (upTo > this.seenTo) this.seenTo = upTo;
    for (const [id, mark] of this.news) if (mark <= upTo) { this.news.delete(id); this.viewed.delete(id); }
  }
  private tellUnread(): void {
    const unread = [...this.news.keys()].filter((id) => !this.viewed.has(id));
    if (unread.join() !== this.state.unread.join()) this.set({ unread });
  }
  /** One of them was really before him, from its beginning to its end (use-seen.ts). Never on a page that is hidden, or locked. */
  saw(id: string): void {
    if (this.state.at !== 'open' || !this.deps.visible() || !this.news.has(id) || this.viewed.has(id)) return;
    this.viewed.add(id);
    this.tellUnread();
    void this.tellSeen();
  }
  /** How far he has seen: up to the last one before the first that he hasn't. */
  private seenUpTo(): string | null {
    let mark: string | null = null;
    for (const [id, m] of [...this.news].sort(([, a], [, b]) => (a < b ? -1 : 1))) { if (!this.viewed.has(id)) break; mark = m; }
    return mark;
  }
  /** Her door is told that. When it doesn't arrive, it is told with the next look at her; when he has seen more meanwhile (two come into view together), at once. */
  private async tellSeen(): Promise<void> {
    if (this.telling || this.closed) return;
    const mark = this.seenUpTo();
    if (!mark) return;
    let arrived = false;
    this.telling = true;
    try {
      const { mark: upTo } = await this.ask<{ mark: string }>('POST', '/seen', { mark, ...(this.chat ? { chat: this.chat } : {}) });
      if (this.closed) return;
      this.forget(upTo);
      this.tellUnread();
      arrived = true;
    } catch (e) {
      const { code } = codeOf(e);
      if (code === 'locked' && this.state.at === 'open') this.lock();
      // Another chat is open there, or the door knows no such thing: nothing to tell any more.
      if (code === 'not_found' || code === 'bad_request') this.forget(mark);
    } finally { this.telling = false; }
    if (arrived && (this.seenUpTo() ?? '') > mark) void this.tellSeen();
  }

  async loadOlder(): Promise<void> {
    const { older, loadingOlder } = this.state;
    if (!older || loadingOlder) return;
    this.set({ loadingOlder: true });
    const [first] = this.known;
    // Only in front of the very message it was asked for: meanwhile the page can have started again at the newest ones.
    const same = () => (first && this.known[0] ? indexOf([this.known[0]], first) === 0 : first === this.known[0]);
    const put = (more: Said[], next: string | null) => {
      if (!same()) return;
      this.known = [...more, ...this.known];
      this.deep = true;
      this.set({ lines: [...more, ...this.state.lines], older: next, begins: next === null });
    };
    try {
      const page = await this.ask<HistoryPage>('GET', `/history?limit=${PAGE}&before=${encodeURIComponent(older)}`).catch((e) => { if (codeOf(e).code === 'not_found') return null; throw e; });
      const found = page ? { more: page.messages.map(said), older: page.older } : first ? await this.before(first) : null;
      // Her door gives a way back only when something is there. Nothing came all the same: that is no beginning, and the way stays.
      if (page && !page.messages.length) throw new Refused('no_older');
      if (found) put(found.more, found.older);
      // It isn't in the history any more, or too far back: the newest ones, with a way that works. While an answer is being read, that is after it.
      else if (same()) { this.known = []; this.deep = false; this.gap = true; await this.refresh(true); }
    } catch (e) {
      const { code, retryAfter } = codeOf(e);
      if (code === 'locked') this.lock();
      else this.set({ note: { code, cameBack: false, retryAfter } });
    } finally { this.set({ loadingOlder: false }); }
  }

  /** A picture that couldn't be fetched: her door may have been started again, and the history then gives the ids anew. Not in the middle of an answer. */
  async pictureGone(picture: string): Promise<void> {
    if (this.refetched.has(picture) || this.now?.stream || this.closed) return;
    this.refetched.add(picture);
    // Nine of them missing are one look at the history, and all nine wait for it.
    await (this.refetching ??= this.refresh(true).catch(() => undefined).finally(() => { this.refetching = null; }));
  }

  // ── The passkey ───────────────────────────────────────────────────────────────────────────

  /** One touch, asked for by the press that is happening now. */
  private async touch(begin: () => Promise<{ challenge_id: string; options: unknown }>, phone = false): Promise<{ challenge_id: string; credential: unknown }> {
    const asked = await begin();
    if (this.closed) throw new Refused('cancelled'); // nobody is asked for a finger after a sign-out
    try {
      return { challenge_id: asked.challenge_id, credential: await this.deps.touch(phone ? { ...(asked.options as object), hints: ['hybrid'] } : asked.options) };
    } catch (e) {
      const name = (e as { name?: string } | null)?.name;
      throw new Refused(name === 'NotAllowedError' || name === 'AbortError' ? 'cancelled' : 'no_passkey');
    }
  }

  /** `byItself`: nobody pressed (open() decides). It says nothing when the browser wants a press first: the button is there. `phone`: the passkey is on another device; the
   *  browser is asked to begin with its code to scan. What is signed and who checks it stays the same. */
  async unlock(byItself = false, phone = false): Promise<void> {
    if (this.state.unlocking) return;
    this.set({ unlocking: true, unlockWhy: null });
    let shown = 0;
    try {
      const answer = await this.touch(async () => {
        const asked = await this.ask<{ challenge_id: string; options: unknown }>('POST', '/unlock', { step: 'begin' });
        if (this.closed || (byItself && !this.deps.opening.still())) throw new Refused('not_now');
        shown = this.deps.now();
        return asked;
      }, phone);
      await this.ask('POST', '/unlock', { step: 'answer', ...answer });
      safeLocal.set(HEARD + this.userId, '1');
      if (this.now?.stream) this.set({ at: 'open' }); else await this.refresh(true);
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
    const names = files.filter((f) => !f.preview).map((f) => f.name), previews = files.flatMap((f) => f.preview ?? []);
    if (names.length) talk.line.files = names;
    if (previews.length) talk.line.previews = previews;
    talk.after = [...this.news.values()].sort().at(-1);
    this.set({ draft: '', note: null, tookBack: null });
    this.aside = [];
    this.cameBack = [];
    if (first) {
      // What is being asked just now would be older than this message, so it is dropped and made up for afterwards.
      if (this.asking || (this.unknown && this.unknown.id !== id)) this.gap = true;
      this.unknown = null;
      this.hush();
      this.lastHeard = at;
      this.kept = { id, text, since: talk.since, files: same };
      this.begin(talk);
      this.set({ sent: id });
    } else { this.talks.push(talk); this.tellWaiting(); }
    await this.carry(talk);
  }

  // ── Telling her something meanwhile ───────────────────────────────────────────────────────

  /** What he has typed, for the answer she is giving now. Is she done in that very moment, it goes as his next message. */
  async tellNow(): Promise<void> {
    const { live, steers, at, draft } = this.state;
    const text = draft.trim(), run = live?.run;
    if (this.closed || !text || at !== 'open') return;
    if (!steers || !run || live.lost || live.stopping) { await this.send(); return; }
    if (this.files.count) return; // files go with a message, not with a hint, and there is no such button then
    if (tooLongForNow(text)) return; // the page says so while he writes
    const id = this.kept?.text === text ? this.kept.id : this.deps.uuid(), now = this.deps.now();
    const { line } = aTalk(id, text, now, now + this.skew);
    const hint: Hint = { id, text, line, since: now + this.skew, run, nth: (written += 1), how: 'going', stream: new AbortController(), missed: 0 };
    this.told.push(hint);
    keepHint(this.userId, hint);
    this.set({ draft: '', note: null, tookBack: null, sent: id });
    this.aside = [];
    this.cameBack = [];
    this.tellHints();
    let failure: Refused | null = null, ended = false;
    let late: Talk | null = null as Talk | null;
    try {
      const res = await this.deps.fetch(`${BASE}/send`, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ message_id: id, text, while: 'steer', run }), signal: hint.stream!.signal });
      this.setClock(res);
      if (!res.ok || !res.body) throw refusedBy(await res.json().catch(() => null));
      await this.read(res.body, hint.stream!, (e) => {
        if (e.event === 'end') { ended = true; return; }
        if (e.event === 'error') throw refusedBy(e);
        if (this.kept?.id === id) this.kept = null;
        if (late) { this.lineSays(late, e); return; }
        if (e.event === 'added') { hint.how = e.at === 'step' ? 'step' : 'thought'; this.tellHints(); }
        if (e.event === 'read') { dropHint(this.userId, id); hint.how = 'read'; this.tellHints(); this.place(hint); }
        if (e.event === 'queued') late = this.tooLate(hint, String(e.run));
      });
      if (!ended) throw new Refused('lost');
    } catch (e) { failure = codeOf(e); }
    hint.stream = null;
    if (this.closed) return;
    if (late) {
      // From here on it is a message like any other.
      late.stream = null;
      late.busy = false;
      if (!this.going().includes(late)) return;
      if (failure) await this.after(failure, late); else await this.done(late);
      return;
    }
    if (!this.told.includes(hint) || (!failure && hint.how === 'read')) return;
    if (!failure || ['lost', 'update', 'already_sent'].includes(failure.code)) {
      if (hint.how !== 'read') hint.how = 'asking';
      this.tellHints();
      this.lookAfterHints(0);
      return;
    }
    this.hintBack(hint, failure.code, failure.retryAfter);
    if (failure.code === 'locked') this.lock();
  }
  /** No longer on its way to her: read, a message of its own, or back in his box. */
  private letGo(hint: Hint): void { this.told = this.told.filter((h) => h !== hint); dropHint(this.userId, hint.id); }
  private tellHints(): void { this.set({ told: this.told.map(({ id, text, how, used, cut }) => ({ id, text, how, used: !!used, cut: !!cut })) }); }
  /** She was done before she read it, and her door has sent it on as the next message. */
  private tooLate(hint: Hint, run: string): Talk {
    this.letGo(hint);
    this.tellHints();
    const talk: Talk = { ...aTalk(hint.id, hint.text, Date.parse(hint.line.at), hint.since), run, posted: true, busy: true, fresh: true, stream: hint.stream };
    if (!this.now && !this.state.live && !this.talks.length) { this.hush(); this.begin(talk); } else { this.talks.push(talk); this.tellWaiting(); }
    return talk;
  }
  /** It went nowhere: his words are in the box again. */
  private hintBack(hint: Hint, code: Code, retryAfter: number | null = null): void {
    this.letGo(hint);
    this.tellHints();
    // Her door had it and it is nowhere now (a Stop, a restart of the door): it may still know the number, and would call it already sent. So it gets a new one.
    this.kept = code === 'lost' || code === 'not_read' ? null : { id: hint.id, text: hint.text, since: hint.since };
    if (code === 'bad_request') this.set({ steers: false }); // her door can't, whatever it said before
    this.toBox({ text: hint.text, since: hint.since, nth: hint.nth });
    this.set({ note: { code, cameBack: true, retryAfter, cut: !!hint.cut } });
  }
  /** What she has read stands in the talk before the answer it went into, once that is there. Stopped before she went on, it stands behind: she has it with his next message. */
  private place(hint: Hint): void {
    const { lines } = this.state, at = lines.findIndex((l) => l.id === `reply-${hint.run}`), reply = lines[at];
    if (reply?.kind !== 'said') return;
    this.letGo(hint);
    hint.next = reply.result === 'stopped' && !hint.used;
    this.had.push(hint);
    const to = hint.next ? at + 1 : at;
    this.set({ lines: this.marked([...lines.slice(0, to), hint.line, ...lines.slice(to)]) });
    this.tellHints();
  }
  /** She goes on, so she goes on with what she has read. */
  private goesOn(): void {
    const read = this.told.filter((h) => h.how === 'read' && !h.used && h.run === this.state.live?.run);
    for (const h of read) h.used = true;
    if (read.length) this.tellHints();
  }
  /** What her door and the history say of hints whose line is gone, and of those another page has sent. */
  private sortHints(status: Status, history: Said[]): void {
    const added = status.added ?? [];
    for (const { run, message_id: id, since, at, text, cut } of added) {
      const how = at === 'step' ? 'step' as const : 'thought' as const, mine = this.told.find((h) => h.id === id);
      if (!mine) this.told.push({ id, text, line: { ...aTalk(id, text, since - this.skew, since).line, cut }, nth: (written += 1), cut, since, run, how, stream: null, missed: 0 }); else if (!mine.stream) Object.assign(mine, { how, missed: 0 });
    }
    for (const hint of this.told.filter((h) => !h.stream && !added.some((a) => a.message_id === h.id))) {
      const at = history.findIndex((l) => isIt(l, hint));
      if (this.going().some((t) => t.id === hint.id)) this.letGo(hint); // her next message by now
      else if (at !== -1) {
        // She has read it. While her answer is still being read here, the page doesn't have the history's lines, and it stays in sight as it is.
        hint.how = 'read';
        dropHint(this.userId, hint.id);
        if (!this.state.lines.some((l) => isIt(l, hint))) { this.place(hint); continue; }
        this.letGo(hint);
        hint.next = this.stopped === hint.run && !history.slice(at + 1).some((l) => l.who === 'novie' && !l.began);
        this.had.push(hint);
      }
      // Nowhere, twice: it could have been on its way from one place to the other. Back into the box, and never sent on by the page itself.
      else if (hint.how !== 'read') { if (!hint.kept || this.deps.now() + this.skew - hint.since > 10_000) hint.missed += 1; hint.how = 'asking'; if (hint.missed > 1) this.hintBack(hint, 'lost'); }
    }
    this.tellHints();
    if (this.had.some((h) => h.next)) this.set({ lines: this.marked(this.state.lines) });
    if (this.told.some((h) => !h.stream && h.how !== 'read')) this.lookAfterHints(this.told.some((h) => h.how === 'asking') ? 2000 : 5000);
  }
  /** Also while her answer is still being read: `refresh` doesn't ask then. */
  private lookAfterHints(ms: number): void {
    this.hintWait?.();
    this.hintWait = null;
    if (this.closed) return;
    const look = async () => {
      this.hintWait = null;
      if (this.closed || !this.told.some((h) => !h.stream) || !this.deps.visible()) return; // open() looks when the page is back
      try {
        const status = await this.ask<Status>('GET', '/status');
        if (!status.unlocked) { this.lock(); return; }
        const { messages } = await this.ask<HistoryPage>('GET', `/history?limit=${PAGE}`);
        this.hintTries = 0;
        if (this.closed) return;
        this.adopt(status.waiting ?? []);
        this.tellWaiting();
        this.sortHints(status, messages.map(said));
        if (!this.now?.stream && this.told.some((h) => !h.stream && h.how === 'read')) await this.refresh(true); // it stands in the history, so it comes from there
      } catch (e) {
        if (codeOf(e).code === 'locked') { this.lock(); return; }
        this.lookAfterHints(RETRY_MS[Math.min(this.hintTries, RETRY_MS.length - 1)]!);
        this.hintTries += 1;
      }
    };
    if (ms) this.hintWait = this.deps.later(() => look(), ms); else void look();
  }

  /** Her turn to read this one. */
  private begin(talk: Talk): void {
    this.now = talk;
    this.had = [];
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
          // Her door counts it the same way: with a message of his he has seen what she wrote before it.
          if (talk.after) { this.forget(talk.after); this.tellUnread(); }
          arrived();
        }
        this.lineSays(talk, e);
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
  private lineSays(talk: Talk, e: Record<string, unknown>): void {
    if (e.event === 'alive') { if (talk === this.now) this.tell(); return; } // a long quiet step: she is still at it
    const takenElsewhere = talk !== this.now && talk.early.every((x) => x.event === 'accepted' || x.event === 'alive' || x.event === 'asleep');
    if ((talk.taking || takenElsewhere) && e.event === 'reply' && e.result === 'stopped' && !String(e.text).trim()) { talk.unread = true; return; }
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
    this.set({ live: null, card: null, doing: null });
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
      if (has) this.gap = true; else this.unknown = { id: talk.id, text: talk.text, back: false, said: talk.since };
      this.set({ live: { ...(this.state.live ?? newLive()), attached: false } });
      await this.refresh(true);
      return;
    }
    this.giveBack(talk, code, retryAfter);
    if (code === 'locked') { this.lock(); return; }
    if (code === 'away') this.set({ mood: 'away', wakes: null, awayUntil: null });
    if (this.now || this.state.live || await this.next()) return;
    // Sending called off the wait for an earlier answer.
    const ms = Math.min(this.owedMs(), code === 'away' ? AWAY_MS : Infinity, this.gap ? 2000 : Infinity);
    if (ms < Infinity) this.again(ms);
  }

  /** His words go back into the box, before anything he has typed since, and with them what would have followed and hasn't left yet. */
  private giveBack(mine: { id: string; text: string; since?: number; said?: number }, code: Code, retryAfter: number | null = null): void {
    const back = [...this.going().filter((t) => t.id === mine.id), ...this.talks.filter((t) => !t.posted && t.id !== mine.id)].flatMap((t) => t.files);
    const { draft, lines } = this.state;
    // Her answer that was found again after a reload has no message of this page: it and her question stay, and Stop stays with it.
    const first = this.now ? this.now.id === mine.id : !this.state.live?.run;
    const words = [mine.text, ...this.talks.filter((t) => !t.posted && t.id !== mine.id).map((t) => t.text), draft];
    this.talks = this.talks.filter((t) => t.posted && t.id !== mine.id);
    if (first) this.now = null;
    const spent = code === 'not_found' || code === 'unfinished', names = spent ? back.filter((f) => !f.blob).map((f) => f.name) : [];
    this.files.giveBack(back, spent);
    this.kept = { id: mine.id, text: mine.text, since: mine.said ?? mine.since, files: back.map((f) => f.id).join() };
    if (this.unknown) this.unknown.back = true;
    this.set({ ...(first ? { live: null, card: null } : {}), lines: lines.filter((l) => l.id !== mine.id), draft: joined(words), note: { code, cameBack: true, retryAfter, ...(names.length ? { names } : {}) } });
    this.tellWaiting();
  }

  /** Takes back a message that still waits: she never reads it. His words are in the box again (to change them), or kept at hand. */
  async takeBack(id: string, toBox = true): Promise<void> {
    const talk = this.talks.find((t) => t.id === id);
    if (!talk || talk.taking || talk.cut || (talk.posted && !talk.run)) return;
    talk.toBox = toBox;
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
    this.dropTo(talk, !begun && talk.taking);
    if (begun) { this.gap = true; if (!this.now?.stream) await this.refresh(true); }
  }
  /** What he took back goes into the box after all. */
  putBack(): void {
    const back = this.aside.splice(0);
    for (const one of back) this.files.giveBack(one.files, one.posted && !this.files.drops);
    const words = this.state.tookBack;
    if (words) this.set({ tookBack: null, draft: joined([words, this.state.draft]) });
    else this.set({ tookBack: null });
  }
  private dropTo(talk: Talk, box: boolean): void {
    this.talks = this.talks.filter((t) => t !== talk);
    if (box && !talk.toBox) { this.aside.push(talk); this.aside.sort((a, b) => a.since - b.since || a.nth - b.nth); this.set({ tookBack: joined(this.aside.map((t) => t.text || (t.line.files ?? []).join(', ') || '\u2026')) }); }
    else if (box) { this.toBox(talk); this.files.giveBack(talk.files, talk.posted && !this.files.drops); } // sent again it is a new message: her door remembers the number of this one
    this.tellWaiting();
  }
  /** Before what stands in the box. Several that come back stand there as he wrote them, whichever is first to come. */
  private toBox(one: Pick<Talk, 'text' | 'since' | 'nth'>): void {
    const { draft } = this.state, before = joined(this.cameBack.map((t) => t.text));
    const there = !!before && (draft === before || draft.startsWith(`${before}\n\n`));
    this.cameBack = [...(there ? this.cameBack : []), { text: one.text, since: one.since, nth: one.nth }].sort((a, b) => a.since - b.since || a.nth - b.nth);
    this.set({ draft: joined([...this.cameBack.map((t) => t.text), there ? draft.slice(before.length + 2) : draft]) });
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
    if (e.event === 'text' || e.event === 'aside' || e.event === 'approval' || (e.event === 'tool' && e.state === 'started')) this.goesOn();
    switch (e.event) {
      case 'accepted': this.set({ mood: 'answering', live: { ...live, run: String(e.run) } }); return;
      case 'asleep': this.set({ mood: 'asleep', wakes: validIso(e.until), awayUntil: null, live: { ...live, asleepUntil: validIso(e.until) } }); return;
      case 'text': this.set({ mood: 'answering', live: { ...live, began: true, text: live.text + String(e.add), tool: null, asleepUntil: null } }); return;
      case 'aside': this.set({ mood: 'answering', live: { ...live, began: true, aside: String(e.text), asleepUntil: null } }); return;
      case 'tool': this.set({ mood: 'answering', live: { ...live, began: true, tool: e.state === 'started' ? String(e.name) : null, asleepUntil: null } }); return;
      case 'approval': this.set({ live: { ...live, began: true } }); this.show(e as unknown as Card); return;
      case 'approval_over': if (this.state.card?.request === e.request) this.decided(this.state.card!, e.result as Outcome); return; // only of the one he sees
      case 'reply': {
        const line = replyOf(e, this.deps.now());
        const mine = [...this.state.lines].reverse().find((l): l is Said => l.kind === 'said' && l.who === 'him');
        if (mine) this.owe(mine, line);
        const read = this.told.filter((h) => h.how === 'read' && h.run === String(e.run));
        for (const h of read) h.next = line.result === 'stopped' && !h.used;
        this.had.push(...read);
        if (read.length) { this.told = this.told.filter((h) => !read.includes(h)); this.tellHints(); }
        // The history can have been quicker.
        const last = this.state.lines.at(-1);
        const seen = last?.kind === 'said' && last.who === 'novie' && !last.result && last.text.trim() === line.text.trim() ? this.state.lines.slice(0, -1) : this.state.lines;
        if (this.now?.files.length) this.gap = true;
        this.set({ mood: line.why === 'kept' || line.why === 'away' ? 'away' : 'awake', awayUntil: null, ...(line.why === 'kept' || line.why === 'away' ? { wakes: null } : {}), live: null, card: null, lines: this.marked([...seen, ...read.filter((h) => !h.next).map((h) => h.line), line, ...read.filter((h) => h.next).map((h) => h.line)]) });
        this.things.noteRefs(line.things);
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
    try { await this.ask('POST', '/stop', { run }); this.stopped = run; if (!this.now?.stream) await this.refresh(false); return true; } catch (e) {
      const { code, retryAfter } = codeOf(e);
      if (!this.state.live) return true;
      if (code === 'not_found') { this.set({ live: { ...this.state.live, stopping: false, run: null } }); if (!this.now?.stream) await this.refresh(true); return true; }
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
    if (!card || this.over(card)) { if (this.state.card) this.set({ card: null }); return; }
    // New words under the same number are shown, and count as unread: never the old ones with a button that allows something else.
    if (this.shows(card)) return;
    const left = Date.parse(card.expires) - (this.deps.now() + this.skew);
    this.set({ card, cardEnds: this.deps.now() + Math.min(Math.max(Number.isNaN(left) ? 0 : left, 0), FIVE_MINUTES), cardBusy: false, cardWhy: null });
  }

  private over(card: Card): boolean { return this.answered.get(card.request) === questionOf(card); }
  private shows(card: Card): boolean { return !!this.state.card && questionOf(this.state.card) === questionOf(card); }

  /** The card goes away and one line says what became of it, once. */
  private decided(card: Card, outcome: Outcome): void {
    const { request } = card, before = this.answered.has(request);
    if (this.over(card)) return;
    this.answered.set(request, questionOf(card));
    this.set({ lines: [...this.state.lines, { kind: 'answered', id: `answered-${request}${before ? `-${card.generation}` : ''}`, outcome }], ...(this.state.card?.request === request ? { card: null, cardBusy: false, cardWhy: null } : {}) });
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
      // She asks something else by now: his yes was for the words he had read.
      if (this.state.card && !this.shows(card)) return;
      const done = await this.ask<{ choice?: string }>('POST', '/approval', { step: 'answer', ...which, ...touch });
      if (done.choice !== choice) throw new Refused('door_failed');
      if (!this.state.card || this.shows(card)) this.decided(card, choice);
    } catch (e) {
      const { code } = codeOf(e);
      if (!this.shows(card)) return;
      if (code === 'approval_over' || code === 'not_found') { this.answered.set(card.request, questionOf(card)); this.set({ card: null, note: { code: 'approval_over', cameBack: false, retryAfter: null } }); return; }
      this.set({ cardWhy: code });
      if (code === 'locked') this.lock();
    } finally { if (this.shows(card)) this.set({ cardBusy: false }); }
  }
}

interface Status { /** The newest one she began herself. Null: there is none. Not there: nobody can say. */ began?: { message: string; at: string; mark: string; seen: boolean } | null; chat?: string | null; files?: boolean; doing?: Doing | null; /** Not with an older door. */ keys?: unknown; unlocked: boolean; novie?: Mood; wakes?: string | null; runs?: string[]; approval?: Card | null; things?: unknown;
  steer?: boolean; added?: { run: string; message_id: string; since: number; at: 'step' | 'thought'; text: string; cut: boolean }[] | null;
  waiting?: { run: string; message_id: string; since: number; why: 'behind' | 'asleep' | 'kept'; text: string; cut: boolean; files?: HerFile[] }[] | null }
interface HerFile { file: string; name: string; size: number }
const KINDS = new Set(['image/png', 'image/jpeg', 'image/webp', 'image/gif']);
/** Only what the page can use; an older server names none. */
const shownOf = (raw: unknown): { shown?: Shown[] } => {
  const shown = Array.isArray(raw) ? raw.filter((x): x is Shown => typeof x?.picture === 'string' && KINDS.has(x.type)) : [];
  return shown.length ? { shown } : {};
};
interface HistoryPage { messages: { message: string; at: string; who: 'him' | 'novie'; text: string; cut: boolean; pictures: number; files?: string[]; shown?: unknown; things?: unknown; began?: boolean }[]; older: string | null }
/** Several messages of his in a row and then at least as many answers: she has read them all before the first answer was written down. */
function allAnswered(all: Said[], mine: Said): boolean {
  const history = all.filter((l) => !l.began), at = history.indexOf(mine);
  let from = at, to = at, hers = 0;
  while (history[from - 1]?.who === 'him') from -= 1;
  while (history[to + 1]?.who === 'him') to += 1;
  while (history[to + 1 + hers]?.who === 'novie') hers += 1;
  return hers >= to - from + 1;
}
const FAILED = new Set<unknown>(['kept', 'away', 'model', 'too_long', 'door']);
/** An older door gives no reason, a newer one may give one that this page doesn't know. */
const failedBy = (code: unknown): Failed => (FAILED.has(code) ? code as Failed : 'failed');
let written = 0;
/** `at` on this device's clock, `since` on the server's. */
const aTalk = (id: string, text: string, at: number, since: number): Talk => ({
  id, text, cut: false, line: { kind: 'said', id, who: 'him', at: new Date(at).toISOString(), text, cut: false, pictures: 0 }, since, files: [], nth: (written += 1),
  run: null, posted: false, busy: false, stream: null, early: [], over: false, taking: false, toBox: true, unread: false, fresh: false, asked: false,
});
/** Her whole answer as a line. At her step limit she stopped by herself and summed up: that is her answer, not a fault. */
function replyOf(e: Record<string, unknown>, now: number): Said {
  const limit = e.result === 'failed' && e.code === 'limit';
  const result = !limit ? e.result as 'completed' | 'stopped' | 'failed' : String(e.text).trim() ? 'completed' : 'stopped';
  return { kind: 'said', id: `reply-${String(e.run)}`, who: 'novie', at: new Date(now).toISOString(), text: String(e.text), cut: e.cut === true, pictures: Number(e.pictures) || 0, ...shownOf(e.shown), ...thingsOf(e.things), result, why: result === 'failed' ? failedBy(e.code) : undefined };
}
/** Whether a line is this message of his. The history has its own id for it, and its clock is another one, so a minute is allowed for. */
const isIt = (l: Line, mine: { id: string; text: string; since: number }): boolean =>
  l.id === mine.id || (l.kind === 'said' && l.who === 'him' && l.text.trim() === mine.text.trim() && Date.parse(l.at) > mine.since - 60_000);
/** Where this message stands in the history. After a restart of her door it can have another id. */
const indexOf = (history: Said[], one: Said): number => history.findIndex((l) => l.id === one.id || (l.at === one.at && l.who === one.who && l.text === one.text));
const joined = (words: string[]): string => words.filter((w) => w.trim()).join('\n\n');
const said = (m: HistoryPage['messages'][number]): Said => ({ kind: 'said', id: m.message, who: m.who, at: m.at, text: m.text, cut: m.cut, pictures: m.pictures, ...(Array.isArray(m.files) && m.files.length ? { files: m.files.filter((f): f is string => typeof f === 'string') } : {}), ...shownOf(m.shown), ...(m.who === 'novie' ? thingsOf(m.things) : {}), ...(m.began === true && m.who === 'novie' ? { began: true as const } : {}) });

let current: NovieTab | null = null;
let looking: ReturnType<typeof setInterval> | null = null;
const cameBack = () => { if (document.visibilityState === 'visible') void current?.back(); };
/** What he had written when his session ran out, until he is signed in again: in this page's memory only, and for him only. */
let unsent: Unsent | null = null;
/** The one chat of this account in this tab. It stays when he looks at another page, and goes with the account. */
export function novieTabOf(userId: string): NovieTab {
  if (current?.userId !== userId) {
    current?.close();
    current = new NovieTab(userId, undefined, unsent?.userId === userId ? unsent : null);
    unsent = null;
    // Also while he is on another page: her sign in the menus says how she is.
    looking ??= setInterval(() => { void current?.glance(); }, GLANCE_MS);
    (looking as { unref?: () => void }).unref?.();
    // The same function each time, so it is there once.
    document.addEventListener('visibilitychange', cameBack);
  }
  return current;
}
// Wherever the ordinary chats are forgotten, so is this one: a sign-out, a session that is gone, another account in this browser. Only his own unsent words
// outlive a session that ran out under him; a sign-out, or anybody else signing in, takes them too.
registerNovieClearer((how, userId) => {
  if (how === 'signed-in') {
    if (unsent && unsent.userId !== userId) unsent = null;
    if (current && current.userId !== userId) { current.close(); clearActiveNovieThings(); current = null; }
    return;
  }
  if (how === 'ran-out') unsent = current?.unsent() ?? unsent; else if (how === 'left' || current) unsent = null;
  current?.close();
  clearActiveNovieThings();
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
