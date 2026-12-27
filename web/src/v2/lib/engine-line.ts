// What the engine does for a running answer (A53): the `engine` events of the chat's own stream (shape: the gate's status, version 1, with the
// server's own states `shortening` and `tool`), read field by field, and the plain words for them. Pure, so it is unit-tested.
// Every word stands for a field that really came. No time, percent or reason without its number or code; an unknown state is only "Working on it".

import type { EngineStatus, EngineView } from '../../shared/types';
export type { EngineView };

type Bag = Record<string, unknown>;
const bag = (v: unknown): Bag | null => (v && typeof v === 'object' && !Array.isArray(v) ? v as Bag : null);
const num = (v: unknown, max = 1e15): number | null => (typeof v === 'number' && Number.isFinite(v) && v >= 0 && v <= max ? v : null);
const word = (v: unknown): string | null => (typeof v === 'string' && /^[a-z_]{1,40}$/.test(v) ? v : null);

/** One status as it came; null when it is not this shape. Accepts the event with the object in it or beside its `type`. */
export function parseEngine(raw: unknown): EngineStatus | null {
  const outer = bag(raw);
  const o = bag(outer?.status) ?? outer;
  if (!o || (o.v !== undefined && o.v !== 1)) return null;
  const state = word(o.state);
  if (!state) return null;
  const w = bag(o.wait); const r = bag(o.read); const x = bag(o.write); const e = bag(o.end);
  // A reading with nothing filled in is one the engine says nothing about.
  const told = r && Object.values(r).some((v) => v !== null && v !== undefined);
  return {
    state, call: num(o.call, 1e6), at: num(o.at), since: num(o.since),
    wait: w && { position: num(w.position, 10000), behind: word(w.behind), leftS: num(w.leftS, 86400) },
    read: r && told ? { total: num(r.total), kept: num(r.kept), done: num(r.done), pct: num(r.pct, 100), tokPerS: num(r.tokPerS), leftS: num(r.leftS, 86400), anew: word(r.anew), why: word(r.why) } : null,
    write: x && { tokens: num(x.tokens), tokPerS: num(x.tokPerS), thinking: typeof x.thinking === 'boolean' ? x.thinking : null },
    slowed: bag(o.slowedBy) !== null,
    end: e && { why: word(e.why), retry: typeof e.retry === 'boolean' ? e.retry : null },
  };
}

const BEFORE_WORDS = ['waiting', 'loading', 'reading'];

/** The next view after an event; the one before stays when the event cannot be read. */
export function nextEngine(prev: EngineView | undefined, raw: unknown, keeps: boolean): EngineView | undefined {
  const status = parseEngine(raw);
  if (!status) return prev;
  const same = !!prev && prev.status.state === status.state && prev.status.call === status.call && prev.status.since === status.since;
  const leftS = status.state === 'reading' ? status.read?.leftS ?? null : status.state === 'waiting' || status.state === 'loading' ? status.wait?.leftS ?? null : null;
  const pct = status.state === 'reading' && status.read?.pct != null ? Math.floor(status.read.pct / 5) * 5 : null;
  // Silence about thinking is no change, as on the server.
  if (same && status.write && status.write.thinking === null) status.write.thinking = prev.status.write?.thinking ?? null;
  const early = BEFORE_WORDS.includes(status.state);
  return {
    status, keeps,
    leftS: same && leftS !== null && prev.leftS !== null ? Math.min(prev.leftS, leftS) : leftS,
    pct: same && pct !== null && prev.pct !== null ? Math.max(prev.pct, pct) : pct,
    again: early && !!prev && (prev.again || prev.status.end?.why === 'made_room'),
  };
}

/** A `queue` event beside or after `engine` events. The server sends both for a wait it reads itself, and only `queue`'s kind of news when the engine's
 *  own feed has ended: whichever came last holds, in the one state the line is drawn from, so a place is never lost and never said twice.
 *  `queue` null: the turn has left the line (`prefill`). Without any engine state before it there is nothing to carry on: undefined, and the plain
 *  line for the place stays. */
export function withQueue(view: EngineView | undefined, queue: { state: 'queued' | 'swapping'; position: number; etaS: number | null } | null, now = Date.now()): EngineView | undefined {
  if (!view) return undefined;
  const { state, wait } = view.status;
  const lined = state === 'waiting' || state === 'loading';
  if (!queue) return lined ? nextEngine(view, { state: 'working', since: now, at: now }, view.keeps) : view;
  const to = queue.state === 'swapping' ? 'loading' : 'waiting';
  const same = state === to;
  // What the engine said about the same wait stays true with a new place; nothing of any other state does.
  return nextEngine(view, {
    state: to, call: view.status.call, at: now, since: same ? view.status.since : now,
    wait: { position: queue.position, behind: to === 'loading' ? 'model' : same ? wait?.behind ?? null : null, leftS: queue.etaS },
  }, view.keeps);
}

const SAID_ENDS = ['engine_restarted', 'engine_error', 'too_long', 'queue_full', 'held', 'length'];
/** What is left of it once the reply is over: how it ended, when that is something to say. */
export const endedEngine = (view: EngineView | undefined): EngineView | undefined => (view && SAID_ENDS.includes(view.status.end?.why ?? '') ? view : undefined);

// ── Words ──

type EngineText = 'waitChat' | 'waitBackground' | 'waitHold' | 'waitHere' | 'waitRoom' | 'waitRoomSoon' | 'waitTurn' | 'place' | 'waking' | 'catchUp' | 'slept' | 'madeRoom' | 'firstRead' | 'readAgain'
  | 'thinking' | 'tool' | 'shortening' | 'allStays' | 'again' | 'working' | 'slower' | 'keepOpen' | 'moment' | 'halfMinute' | 'minute' | 'minutes' | 'pct' | 'pctAlmost' | 'pctMinute' | 'pctMinutes'
  | 'restarted' | 'broke' | 'tooLong' | 'queueFull' | 'tryLater' | 'stillHere' | 'shortenHint' | 'length';
/** A sentence: its key in the catalogue (`chat.engine.<text>`) and its numbers. */
export interface Said { text: EngineText; n?: Record<string, string | number> }
export interface EngineSaid {
  /** Changes when something new is said, not with each number. */
  code: string;
  first: Said;
  rest: Said[];
  action?: 'retry' | 'shorten' | 'goOn';
}

const say = (text: EngineText, n?: Said['n']): Said => ({ text, ...(n ? { n } : {}) });
const minutesOf = (s: number) => Math.max(1, Math.round(s / 60));

/** "About", in whole steps, never a countdown. Nothing when no time came. */
export function aboutTime(leftS: number | null): Said[] {
  if (leftS === null) return [];
  if (leftS < 15) return [say('moment')];
  if (leftS < 45) return [say('halfMinute')];
  const m = minutesOf(leftS);
  return [m === 1 ? say('minute') : say('minutes', { m })];
}

function progress(pct: number, leftS: number | null): Said[] {
  if (leftS === null) return [say('pct', { pct })];
  if (leftS < 45) return [say('pctAlmost', { pct })];
  const m = minutesOf(leftS);
  return [m === 1 ? say('pctMinute', { pct }) : say('pctMinutes', { pct, m })];
}

/** From here on, a wait is long enough to be told why, and to keep the page open for it. */
const LONG_S = 60;
const VERY_LONG_S = 150;

/** Just arrived, or its turn came this moment: the gate gives place 0 and nothing before it. That is no waiting. */
const inNoLine = (s: EngineStatus): boolean => s.state === 'waiting' && s.wait?.position === 0 && s.wait.behind === null;

/** What is said while the answer has no words yet; null when there is nothing to say. `firstMessage`: the chat had none before. */
export function engineSays(view: EngineView, ctx: { firstMessage: boolean }): EngineSaid | null {
  const { status: s, leftS, pct } = view;
  const out = (code: string, first: Said, rest: Said[] = []): EngineSaid => ({ code, first: view.again ? say('again') : first, rest: view.again ? rest.filter((x) => x.text !== 'slower') : rest });
  const slower = s.slowed ? [say('slower')] : [];
  if (s.state === 'loading' || (s.state === 'waiting' && s.wait?.behind === 'model')) return out('waking', say('waking'), aboutTime(leftS));
  if (inNoLine(s)) return null;
  if (s.state === 'waiting') {
    // Next in line needs no number.
    const place = s.wait?.position && s.wait.position > 1 ? [say('place', { n: s.wait.position })] : [];
    switch (s.wait?.behind) {
      case 'chat': return out('wait-chat', say('waitChat'), [...place, ...aboutTime(leftS)]);
      case 'background': return out('wait-background', say('waitBackground'), [...place, ...aboutTime(leftS)]);
      case 'hold': return out('wait-hold', say('waitHold'), [say('waitHere')]);
      case 'room': return out('wait-room', say('waitRoom'), [say('waitRoomSoon')]);
      default: return out('wait', say('waitTurn'), [...place, ...aboutTime(leftS)]);
    }
  }
  // The server knows that the model reads, and nothing about how much: then that is all that is said.
  if (s.state === 'reading' && !s.read) return out('read-firstRead', say('firstRead'), slower);
  if (s.state === 'reading') {
    const spentS = s.at !== null && s.since !== null ? Math.max(0, (s.at - s.since) / 1000) : 0;
    const long = leftS !== null && leftS + spentS >= LONG_S;
    const all = s.read?.anew === 'all';
    const why = s.read?.why;
    // Whether the chat's beginning changed or its copy was never there, the engine does not know; so neither is said.
    const first = all && ctx.firstMessage ? say('firstRead') : all && (long || leftS === null) ? say(why === 'slept' ? 'slept' : why === 'pushed_out' ? 'madeRoom' : 'readAgain') : say('catchUp');
    const far = pct !== null && pct >= 5 && (long || leftS === null);
    const open = !view.keeps && !far && leftS !== null && leftS >= VERY_LONG_S ? [say('keepOpen')] : [];
    return out(`read-${first.text}`, first, [...(far ? progress(pct, leftS) : aboutTime(leftS)), ...open, ...slower]);
  }
  if (s.state === 'shortening') return out('shortening', say('shortening'), [say('allStays')]);
  if (s.state === 'tool' || s.state === 'between') return out('tool', say('tool'));
  if (s.state === 'writing') return s.write?.thinking ? out('thinking', say('thinking'), slower) : null;
  // A question has its own card.
  if (['asking', 'done', 'stopped', 'failed'].includes(s.state)) return null;
  return out('working', say('working'));
}

/** Whether the engine's state goes before the answer's own steps: nothing else can happen then. */
export const engineFirst = (view: EngineView | undefined): boolean => !!view && [...BEFORE_WORDS, 'shortening'].includes(view.status.state) && !(view.status.state === 'reading' && !view.status.read) && !inNoLine(view.status);

/** What is said about how it ended. `saved`: his message is known to be saved. `canShorten`: shortening can help here and was not tried yet. */
export function engineEnd(view: EngineView | undefined, ctx: { failed: boolean; saved: boolean; canShorten: boolean }): EngineSaid | null {
  const end = view?.status.end;
  if (!end) return null;
  const still = ctx.saved ? [say('stillHere')] : [];
  const again = end.retry === false ? {} : { action: 'retry' as const };
  if (end.why === 'length') return ctx.failed ? null : { code: 'length', first: say('length'), rest: [], action: 'goOn' };
  if (!ctx.failed) return null;
  switch (end.why) {
    case 'engine_restarted': return { code: 'restarted', first: say('restarted'), rest: still, ...again };
    case 'engine_error': return { code: 'broke', first: say('broke'), rest: still, ...again };
    case 'queue_full': return { code: 'queue-full', first: say('queueFull'), rest: [say('tryLater')], ...again };
    case 'held': return { code: 'held', first: say('waitHold'), rest: still, ...again };
    case 'too_long': return ctx.canShorten ? { code: 'too-long', first: say('tooLong'), rest: [say('shortenHint')], action: 'shorten' } : { code: 'too-long', first: say('tooLong'), rest: still };
    default: return null;
  }
}

// ── The opened numbers ──

export type EngineNumber = { row: 'kept' | 'toRead' | 'readSoFar' | 'written' | 'speed' | 'time' | 'why'; value: { kind: 'tokens' | 'perSecond' | 'percent' | 'seconds' | 'plain'; n: number } | { kind: 'nothing' } | { kind: 'why'; why: 'slept' | 'pushed_out' | 'no_match' } };

/** Only rows whose number came. The time is the engine's own clock, both ends of it. */
export function engineNumbers(view: EngineView): EngineNumber[] {
  const { status: s } = view;
  const rows: EngineNumber[] = [];
  const add = (row: EngineNumber['row'], kind: 'tokens' | 'perSecond' | 'percent' | 'seconds' | 'plain', n: number | null | undefined) => { if (n !== null && n !== undefined) rows.push({ row, value: { kind, n } }); };
  if (s.state === 'reading' && s.read) {
    const { kept, total, tokPerS, why, anew } = s.read;
    if (kept === 0) rows.push({ row: 'kept', value: { kind: 'nothing' } }); else add('kept', 'tokens', kept);
    if (total !== null && kept !== null && total >= kept) add('toRead', 'tokens', total - kept);
    add('readSoFar', 'percent', view.pct);
    if (tokPerS) add('speed', 'perSecond', tokPerS);
    if (anew !== 'no' && (why === 'slept' || why === 'pushed_out' || why === 'no_match')) rows.push({ row: 'why', value: { kind: 'why', why } });
  }
  if (s.state === 'writing' && s.write) { add('written', 'tokens', s.write.tokens); if (s.write.tokPerS) add('speed', 'perSecond', s.write.tokPerS); }
  if (rows.length && s.at !== null && s.since !== null && s.at - s.since >= 1000) add('time', 'seconds', Math.round((s.at - s.since) / 1000));
  return rows;
}
