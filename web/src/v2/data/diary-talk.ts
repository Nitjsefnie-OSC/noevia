// The conversation of one Diary day, for as long as the tab lives: it goes on while another page is open. No entry text is logged.
// Words he sends are kept in this tab before anything else happens, and let go only once the day was read again and the file has them (or he took them back).
import { useEffect, useSyncExternalStore } from 'react';
import { DIARY_DRAFT_PREFIXES } from '../../shared/diary-draft-keys';
import { localDay, localTimestamp, shiftDay } from '../../shared/diary-data';
import { randomSessionId } from '../../shared/diary-workspace';
import { safeSession, type StorageLike } from '../../shared/safe-storage';
import { conversation, historyOf, readDay, readExchange, type DayEntry, type Exchange, type Kept, type Turn } from '../lib/diary-talk';
import { Refused, talkApi, type TalkApi } from './diary-talk-api';

export const outboxKey = (user: string, day: string): string => `${DIARY_DRAFT_PREFIXES.outbox}${user}:${day}`;
export const talkDraftKey = (user: string, day: string): string => `${DIARY_DRAFT_PREFIXES.talk}${user}:${day}`;

export function readKept(store: Pick<StorageLike, 'getItem'>, user: string, day: string): Kept[] {
  try {
    const v = JSON.parse(store.getItem(outboxKey(user, day)) ?? '[]') as unknown;
    return (Array.isArray(v) ? v as Partial<Kept>[] : []).filter((k) => typeof k?.id === 'string' && typeof k.words === 'string' && k.words.trim())
      .map((k) => ({ id: k.id!, day, words: k.words!, at: typeof k.at === 'number' ? k.at : 0, entryTime: typeof k.entryTime === 'string' ? k.entryTime : '', state: k.state === 'saved' || k.state === 'queued' || k.state === 'unsaved' ? k.state : 'sending', code: typeof k.code === 'string' ? k.code : null }));
  } catch { return []; }
}

export interface TalkState {
  day: string;
  /** The day was read at least once. */
  ready: boolean;
  /** The last read failed: what is shown may not be all. */
  readFailed: boolean;
  /** `old`: this server can't save his words first, so nothing is sent. Null: not known yet. */
  able: 'yes' | 'old' | null;
  turns: Turn[];
  /** The message an answer is being written for in this tab. */
  live: string | null;
  /** His words are on their way or an answer is being written: the box offers Stop. A summary in the making doesn't keep him from writing on. */
  answering: boolean;
  /** Said in this tab since it was opened: these show "Saved", the others their time. */
  fresh: ReadonlySet<string>;
  stopFailed: boolean;
}

interface Clock { now(): Date; later(run: () => void, ms: number): unknown; cancel(timer: unknown): void }
const realClock: Clock = { now: () => new Date(), later: (run, ms) => setTimeout(run, ms), cancel: (timer) => clearTimeout(timer as ReturnType<typeof setTimeout>) };

/** Waits that say nothing about his words themselves: the same id is sent again by itself. */
const PASSING = new Set(['lost', 'offline', 'busy', 'storageAway', 'interrupted', 'companionAway']);
/** Refused for what they are, before anything was kept of them. */
export const NEEDS_CHANGE: ReadonlySet<string> = new Set(['tooLong', 'invalid']);
const AGAIN_MS = [3_000, 10_000, 30_000, 60_000];
const FOLLOW_MS = 3_000;
/** Past midnight the talk goes on for the model too, while the last words are younger than this. */
export const EVENING_MS = 3 * 3_600_000;
/** A missing summary is made up for by the server in its own time. */
const SUMMARY_MS = 30_000;

export class DiaryTalk {
  private state: TalkState;
  private readonly listeners = new Set<() => void>();
  private entries: DayEntry[] = [];
  private records: Exchange[] = [];
  /** What the open line of an answer has said, and what it had said when it ended, until the record was read after that. */
  private readonly lines = new Map<string, { x: Exchange; open: boolean; since: number }>();
  private kept: Kept[];
  private readonly confirmed = new Map<string, number>();
  private readonly fresh = new Set<string>();
  private reads = 0;
  private whole = false;
  /** The outbox stands in the tab's storage. */
  private stored = false;
  private closed = false;
  private alone = false;
  private reading: Promise<void> | null = null;
  private follow: unknown = null;
  private readonly again = new Map<string, { timer: unknown; tries: number }>();
  /** To be sent again, but another answer was being written: they go out right after it. */
  private readonly next = new Set<string>();
  private watched = 0;

  constructor(private readonly user: string, readonly day: string, private readonly api: TalkApi = talkApi, private readonly store: StorageLike = safeSession, private readonly clock: Clock = realClock,
    private readonly dayOf: (day: string) => DiaryTalk = (d) => diaryTalkOf(user, d)) {
    this.kept = readKept(store, user, day);
    this.stored = this.kept.length > 0;
    this.state = { day, ready: false, readFailed: false, able: null, turns: [], live: null, answering: false, fresh: new Set(), stopFailed: false };
    this.draw();
  }

  subscribe = (run: () => void): (() => void) => { this.listeners.add(run); return () => { this.listeners.delete(run); }; };
  get = (): TalkState => this.state;

  /** While a page shows this day. A line that is open goes on without one. */
  watch(): () => void {
    this.watched += 1;
    if (this.watched === 1) void this.open();
    return () => { this.watched -= 1; if (!this.watched) { this.clock.cancel(this.follow); this.follow = null; } };
  }

  private async open(): Promise<void> {
    if (this.afterMidnight()) void this.dayOf(shiftDay(this.day, -1)).read();
    const [able] = await Promise.all([this.api.able(), this.read()]);
    if (able) { this.alone = able.alone; this.set({ able: able.first ? 'yes' : 'old' }); }
    // What he sent, and nobody has said yet that it is saved, goes out again under the same id: nothing is written twice.
    if (this.state.able !== 'old') for (const k of [...this.kept]) if ((k.state === 'sending' || (k.state === 'unsaved' && (k.code === 'signedOut' || PASSING.has(k.code ?? 'lost')))) && !this.lines.get(k.id)?.open) void this.deliver(k.id);
  }

  /** The page came back into view, or the connection did. */
  wake(): void {
    if (!this.watched) return;
    void this.read();
    for (const [id, a] of [...this.again]) { this.clock.cancel(a.timer); this.again.delete(id); void this.deliver(id); }
    if (this.state.able === null) void this.api.able().then((able) => { if (able) { this.alone = able.alone; this.set({ able: able.first ? 'yes' : 'old' }); } });
  }

  /** Records first, then the file: an entry saved in between is then in the file, and never taken for one he deleted. */
  read(): Promise<void> {
    this.reading ??= (async () => {
      const started = ++this.reads;
      try {
        const records = (await this.api.records(this.day)).map(readExchange).filter((x): x is Exchange => !!x);
        const text = await this.api.text(this.day);
        this.records = records;
        this.entries = readDay(text);
        this.whole = true;
        const inFile = new Set(this.entries.map((e) => e.xid));
        const known = new Map(records.map((x) => [x.id, x]));
        // Let go of what the file has, and of what was confirmed before this read began: then the file is right about it.
        this.keep(this.kept.filter((k) => !inFile.has(k.id) && !((this.confirmed.get(k.id) ?? Infinity) < started)));
        for (const [id, line] of this.lines) if (!line.open && line.since < started && (known.has(id) || inFile.has(id))) this.lines.delete(id);
        this.set({ ready: true, readFailed: false });
      } catch {
        this.set({ readFailed: true });
      } finally { this.reading = null; }
      this.plan();
    })();
    return this.reading;
  }

  /** Reads again while something is still being written, here after a broken line or on another device. */
  private plan(): void {
    this.clock.cancel(this.follow);
    this.follow = null;
    if (!this.watched) return;
    const waits = this.records.some((x) => x.running && !this.lines.get(x.id)?.open) || [...this.lines.values()].some((l) => !l.open) || this.kept.some((k) => k.state === 'queued');
    const missing = this.state.turns.some((t) => t.wordsState === 'saved' && t.summaryState === 'failed');
    if (waits || missing || this.state.readFailed) this.follow = this.clock.later(() => { void this.read(); }, waits || this.state.readFailed ? FOLLOW_MS : SUMMARY_MS);
  }

  /** Takes his words. False: nothing was taken, and they stay in the box. */
  send(words: string): boolean {
    // Exactly as typed, blank lines and spaces too: what the file does with them is the server's to say.
    if (!words.trim() || this.state.answering || this.state.able === 'old') return false;
    const id = randomSessionId().toLowerCase();
    this.fresh.add(id);
    const now = this.clock.now();
    this.keep([...this.kept, { id, day: this.day, words, at: now.getTime(), entryTime: localTimestamp(now), state: 'sending', code: null }]);
    void this.deliver(id);
    return true;
  }

  /** "Try again", for words and for an answer: always the same id, and the server makes only what is missing. */
  retry(id: string): void {
    const a = this.again.get(id);
    if (a) { this.clock.cancel(a.timer); this.again.delete(id); }
    if (!this.state.answering) void this.deliver(id);
  }

  /** Words the server won't take as they are go back into the box, to be changed. Only those: of any others it may hold a record, and they would stand there twice. */
  takeBack(id: string): string | null {
    const k = this.kept.find((x) => x.id === id);
    if (!k || k.state !== 'unsaved' || !NEEDS_CHANGE.has(k.code ?? '')) return null;
    this.keep(this.kept.filter((x) => x.id !== id));
    this.lines.delete(id);
    this.draw();
    return k.words;
  }

  async stop(): Promise<void> {
    const id = this.state.live;
    if (!id) return;
    this.set({ stopFailed: false });
    try { await this.api.stop({ exchangeId: id, entryDay: this.day }); } catch { this.set({ stopFailed: true }); }
  }

  /** `was`: the entry as he saw it when he began. If his words there are others by now, nothing is replaced; a summary that has come meanwhile stays. */
  async edit(was: Pick<Turn, 'id' | 'words' | 'summary' | 'block'>, me: string, summary: string): Promise<'saved' | 'conflict' | 'failed'> {
    const id = was.id, e = this.entries.find((x) => x.xid === id);
    if (!e?.block || !me.trim()) return 'failed';
    if (e.block !== was.block) {
      if (e.words !== was.words.trim() || summary !== was.summary) return 'conflict';
      summary = e.summary;
    }
    try {
      const done = await this.api.edit({ xid: id, day: this.day, block: e.block, me, assistant: summary });
      await this.reading; await this.read();
      return done;
    } catch { return 'failed'; }
  }

  /** This account signed out, or another one signed in: its outbox was emptied from outside (shared/account-device-state.ts). From then on this talk writes nothing and sends nothing. */
  private gone(): boolean {
    if (this.stored && this.store.getItem(outboxKey(this.user, this.day)) === null) this.closed = true;
    return this.closed;
  }
  close(): void {
    this.closed = true;
    this.clock.cancel(this.follow);
    for (const a of this.again.values()) this.clock.cancel(a.timer);
    this.again.clear();
  }

  private async deliver(id: string): Promise<void> {
    if (this.gone()) return;
    const kept = this.kept.find((k) => k.id === id), turn = this.state.turns.find((t) => t.id === id);
    const words = kept?.words ?? turn?.words;
    if (!words || this.lines.get(id)?.open) return;
    // One answer at a time; the summary of the one before doesn't hold his next words back.
    if (this.state.answering && this.state.live !== id) { if (kept) this.next.add(id); return; }
    this.next.delete(id);
    if (kept && kept.state !== 'saved' && kept.state !== 'queued') this.mark(id, 'sending', null);
    this.set({ live: id, stopFailed: false });
    try {
      if (this.alone && kept && !this.confirmed.has(id)) {
        const said = await this.api.words({ id, text: words, entryDay: this.day, entryTime: this.sentAt(id) });
        if (said.kind === 'saved' || said.kind === 'queued') this.confirm(id, said.kind);
        else if (said.kind === 'taken') { this.rename(id); return; }
        else { this.fail(id, said.code); return; }
      }
      await this.answer(id, words);
    } finally {
      if (this.state.live === id) this.set({ live: null });
      const [first] = this.next;
      if (first) void this.deliver(first);
    }
  }

  private async answer(id: string, words: string): Promise<void> {
    const before = this.lines.get(id)?.x ?? this.records.find((r) => r.id === id);
    const x: Exchange = { id, message: words, entryTime: this.sentAt(id), startedAt: before?.startedAt ?? this.kept.find((k) => k.id === id)?.at ?? this.clock.now().getTime(), running: true, words: null,
      answer: { state: before?.answer.state === 'complete' ? 'complete' : 'running', by: before?.answer.by ?? null, shortened: before?.answer.shortened ?? false, code: null, reason: null }, summary: { state: 'none', text: '', edited: false, code: null }, content: before?.answer.state === 'complete' ? before.content : '' };
    const line = { x, open: true, since: this.reads };
    this.lines.set(id, line);
    const say = (patch: Partial<Exchange>) => { line.x = { ...line.x, ...patch }; this.draw(); };
    this.draw();
    let ended = false, saved = this.confirmed.has(id) || !this.kept.some((k) => k.id === id), fresh = true;
    try {
      for await (const ev of this.api.answer({ exchangeId: id, entryDay: this.day, entryTime: this.sentAt(id), message: words, history: this.history(id), sessionId: `diary-${this.day}` }, new AbortController().signal)) {
        if (ev.type === 'saved' && ev.part === 'words') { saved = true; this.confirm(id, ev.queued === true ? 'queued' : 'saved'); }
        else if (ev.type === 'words_failed') { this.lines.delete(id); this.fail(id, ev.code ?? 'lost'); ended = true; return; }
        else if (ev.type === 'delta') { say({ content: (fresh && line.x.answer.state !== 'complete' ? '' : line.x.content) + (ev.text ?? '') }); fresh = false; }
        else if (ev.type === 'answer') { say({ content: ev.text ?? '' }); fresh = false; }
        else if (ev.type === 'answered') {
          const none = !line.x.content.trim();
          say({ answer: { state: none ? 'failed' : 'complete', by: ev.by ?? null, shortened: ev.shortened === true, code: none ? 'modelFailed' : null, reason: none ? 'empty_answer' : null }, summary: { state: none ? 'none' : 'running', text: '', edited: false, code: null } });
        }
        else if (ev.type === 'answer_failed') say({ answer: { ...line.x.answer, state: ev.code === 'stopped' ? 'stopped' : 'failed', code: ev.code ?? null, reason: ev.reason ?? null } });
        else if (ev.type === 'saved' && ev.part === 'summary') say({ summary: { state: 'saved', text: ev.text ?? '', edited: ev.edited === true, code: null } });
        else if (ev.type === 'summary_failed') say({ summary: { state: ev.code === 'entryGone' ? 'gone' : 'failed', text: '', edited: false, code: ev.code ?? null } });
        else if (ev.type === 'done') ended = true;
      }
    } catch (e) {
      if (e instanceof Refused) {
        // Said before anything was done: his words are where they were.
        ended = true;
        const code = e.status === 401 ? 'signedOut' : e.status === 403 ? 'locked' : e.status === 429 || e.status === 503 ? 'busy' : e.code ?? 'refused';
        if (e.code === 'serviceTooOld') this.set({ able: 'old' });
        if (e.status === 409 && e.code === 'differentText') { this.lines.delete(id); this.rename(id); return; }
        if (saved) say({ answer: { ...line.x.answer, state: 'failed', code, reason: null } }); else { this.lines.delete(id); this.fail(id, code); }
      }
    } finally {
      line.open = false;
      line.since = this.reads;
      if (!ended && !saved) { this.lines.delete(id); this.fail(id, typeof navigator !== 'undefined' && navigator.onLine === false ? 'offline' : 'lost'); }
      // The line broke after his words were saved: the server goes on, and its record says how. Nothing is called failed here.
      say({ running: !ended && saved });
      void Promise.resolve(this.reading).then(() => this.read());
    }
  }

  /** The first hours of a day, in which the evening before can still be part of the talk. */
  private afterMidnight(): boolean {
    const now = this.clock.now();
    return localDay(now) === this.day && now.getHours() * 3_600_000 < EVENING_MS;
  }

  private history(id: string): { role: string; content: string }[] {
    const own = historyOf(this.state.turns, id);
    if (!this.afterMidnight()) return own;
    const evening = this.dayOf(shiftDay(this.day, -1));
    return evening.lastWithin(new Date(this.sentAt(id)).getTime()) ? [...historyOf(evening.get().turns, ''), ...own].slice(-16) : own;
  }

  /** Whether the last words of this day are less than three hours older than `at`. */
  lastWithin(at: number): boolean {
    const last = [...this.state.turns].reverse().find((t) => t.kind === 'talk' && t.time);
    if (!last) return false;
    const age = at - new Date(`${last.added ?? this.day}T${last.time!.padStart(5, '0')}:00`).getTime();
    return age >= 0 && age < EVENING_MS;
  }

  /** The moment he pressed send, the same on every try: from this tab, from the server's record, or from the entry's own heading. */
  private sentAt(id: string): string {
    const known = this.kept.find((k) => k.id === id)?.entryTime || this.lines.get(id)?.x.entryTime || this.records.find((r) => r.id === id)?.entryTime;
    if (known) return known;
    const e = this.entries.find((x) => x.xid === id);
    return localTimestamp(e?.time ? new Date(`${e.added ?? this.day}T${e.time.padStart(5, '0')}:00`) : this.clock.now());
  }

  private later(id: string): void {
    if (!this.stored) return; // a tab that can't keep them can't tell whose they are later on: he sends them again himself
    const tries = (this.again.get(id)?.tries ?? 0) + 1;
    const timer = this.clock.later(() => { const a = this.again.get(id); if (a) a.timer = null; void this.deliver(id); }, AGAIN_MS[Math.min(tries, AGAIN_MS.length) - 1]!);
    this.again.set(id, { timer, tries });
  }

  private confirm(id: string, state: 'saved' | 'queued'): void {
    this.again.delete(id);
    if (state === 'saved' && !this.confirmed.has(id)) this.confirmed.set(id, this.reads);
    this.mark(id, state, null);
  }

  private fail(id: string, code: string): void {
    this.mark(id, 'unsaved', code);
    if (PASSING.has(code) && this.kept.some((k) => k.id === id)) this.later(id);
  }

  /** This id holds other words on the server: his get an id of their own. */
  private rename(id: string): void {
    const fresh = randomSessionId().toLowerCase();
    this.keep(this.kept.map((k) => (k.id === id ? { ...k, id: fresh, state: 'sending', code: null } : k)));
    this.later(fresh);
  }

  private mark(id: string, state: Kept['state'], code: string | null): void {
    this.keep(this.kept.map((k) => (k.id === id ? { ...k, state, code } : k)));
  }

  private keep(kept: Kept[]): void {
    this.kept = kept;
    if (!this.gone()) {
      const key = outboxKey(this.user, this.day);
      if (kept.length) this.store.setItem(key, JSON.stringify(kept)); else this.store.removeItem(key);
      this.stored = kept.length > 0 && this.store.getItem(key) !== null;
    }
    this.draw();
  }

  private set(patch: Partial<TalkState>): void { this.state = { ...this.state, ...patch }; this.draw(); }

  private draw(): void {
    const exchanges = new Map(this.records.map((x) => [x.id, x]));
    for (const [id, line] of this.lines) exchanges.set(id, { ...line.x, words: exchanges.get(id)?.words ?? line.x.words });
    const turns = conversation(this.entries, [...exchanges.values()], this.kept, this.whole, this.day);
    const live = this.state.live, now = live ? turns.find((t) => t.id === live) : undefined;
    this.state = { ...this.state, turns, fresh: this.fresh, answering: !!now && now.answerState !== 'complete' };
    for (const run of [...this.listeners]) run();
  }
}

const talks = new Map<string, DiaryTalk>();
let whose = '';
export function diaryTalkOf(user: string, day: string): DiaryTalk {
  // Another account in this tab finds nothing of the one before.
  if (whose !== user) { forgetTalks(); whose = user; }
  const key = `${user}:${day}`;
  let talk = talks.get(key);
  if (!talk) { talk = new DiaryTalk(user, day); talks.set(key, talk); }
  return talk;
}
/** For tests: as after a reload, only the tab's storage goes on. */
export function forgetTalks(): void { for (const talk of talks.values()) talk.close(); talks.clear(); }

export function useDiaryTalk(user: string, day: string): { talk: DiaryTalk; state: TalkState } {
  const talk = diaryTalkOf(user, day);
  const state = useSyncExternalStore(talk.subscribe, talk.get, talk.get);
  useEffect(() => {
    const leave = talk.watch();
    const wake = () => { if (document.visibilityState !== 'hidden') talk.wake(); };
    window.addEventListener('focus', wake); window.addEventListener('online', wake); document.addEventListener('visibilitychange', wake);
    return () => { leave(); window.removeEventListener('focus', wake); window.removeEventListener('online', wake); document.removeEventListener('visibilitychange', wake); };
  }, [talk]);
  return { talk, state };
}
