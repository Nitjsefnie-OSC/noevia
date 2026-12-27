import type { HistoryEntry, ReplyVariant, TurnBranch } from './types';

const same = (a: HistoryEntry, b: HistoryEntry) => a.role === b.role && a.content === b.content;

/** #1616: the chat that followed a version of a turn, compared by role and text. */
function sameTail(a: readonly HistoryEntry[], b: readonly HistoryEntry[]): boolean {
  return a.length === b.length && a.every((e, i) => same(e, b[i]));
}
function tailPrefix(shorter: readonly HistoryEntry[], longer: readonly HistoryEntry[]): boolean {
  return shorter.length <= longer.length && shorter.every((e, i) => same(e, longer[i]));
}
/** Two stored versions of a turn are one version when the text is equal and one chat is the start of the other
 *  (a tab that only went on chatting). `exact` asks for the same chat. Edit & re-run with unchanged text makes
 *  two versions with the same text and different chats; those are different versions. */
export function sameBranch(a: TurnBranch, b: TurnBranch, exact = false): boolean {
  if (a.content !== b.content) return false;
  const x = a.tail ?? [];
  const y = b.tail ?? [];
  return exact ? sameTail(x, y) : tailPrefix(x, y) || tailPrefix(y, x);
}

/** #1517: two copies of one turn each hold the answers or versions that tab made (Regenerate, Edit & re-run).
 *  The union keeps `first`'s order, so its `answer`/`branch` pointer still points at the same one, then adds
 *  what only `second` has. Answers are told apart by their text. Versions (`versions`, #1616) by the text of the
 *  turn and the chat after it: the same text with a chat that continues the other is one version (the longer
 *  chat is kept, in the place of the shorter), the same text with a different chat is another version. */
export function unionVariants<T extends { content: string }>(first: readonly T[] | undefined, second: readonly T[] | undefined, versions = false): T[] | undefined {
  if (first === undefined && second === undefined) return undefined;
  const out = [...(first ?? [])];
  if (!versions) {
    const seen = new Set(out.map((v) => v.content));
    for (const v of second ?? []) if (!seen.has(v.content)) { seen.add(v.content); out.push(v); }
    return out;
  }
  const taken = new Set<number>();
  const asBranch = (v: T) => v as unknown as TurnBranch;
  for (const v of second ?? []) {
    const find = (exact: boolean) => out.findIndex((o, i) => !taken.has(i) && sameBranch(asBranch(o), asBranch(v), exact));
    let i = find(true);
    if (i < 0) i = find(false);
    if (i < 0) { out.push(v); taken.add(out.length - 1); continue; }
    taken.add(i);
    if ((asBranch(v).tail ?? []).length > (asBranch(out[i]).tail ?? []).length) out[i] = v;
  }
  return out;
}

/** #1784: a reply core kept for a client that went away (chat-interrupted-turn.cjs). */
function serverKept(e: HistoryEntry): boolean {
  return e.role === 'assistant' && e.interrupted === true;
}

/** #1784 review: a reply this tab settled itself: the person stopped it, or it finished cleanly. A failed reply
 *  (`error`, App.tsx failedReply) or the bare record of changes a failed or cut-off reply saved (no text, a
 *  `stopped` pause: applied-writes.ts appliedRecord) is not. */
function settledHere(e: HistoryEntry): boolean {
  if (e.role !== 'assistant' || serverKept(e)) return false;
  if (e.stopped === true) return true;
  if ((e as { error?: unknown }).error || e.failure) return false;
  return !(e.paused?.reason === 'stopped' && !e.content.trim());
}

/** A saved reply as one stored answer of its turn (the same fields as answerOf in transcript-variants.ts). */
function answerFrom(e: HistoryEntry): ReplyVariant {
  const v = {
    content: e.content, reasoning: e.reasoning, reasoningMs: e.reasoningMs, toolCalls: e.toolCalls, stats: e.stats, warning: e.warning, senderLabel: e.model,
    routingDecision: e.routingDecision, routeFallbacks: e.routeFallbacks, sources: e.sources, stopped: e.stopped, ui: e.ui,
  };
  return Object.fromEntries(Object.entries(v).filter(([, value]) => value !== undefined)) as unknown as ReplyVariant;
}

/** Of two copies' replies to the same turn, the one that is shown. */
function shownReply(theirs: HistoryEntry, ours: HistoryEntry): HistoryEntry {
  // #1784: the server keeps a reply whose client went away as `interrupted` (core #679). When this tab
  // settled the same reply itself, by the person's Stop or by finishing cleanly, its own copy is the answer:
  // the server's copy can hold text the engine produced after Stop that was never shown, and would replace
  // the quiet Stopped note with the interrupted one. A copy cut short by a dropped connection (an error, or
  // only the record of saved changes) is not settled: the longer copy still wins.
  // #2116: a reply that failed is only the record of the failure and any text it had streamed in. When exactly one copy
  // failed, the other one is the answer, however long the failed copy's partial text is.
  if (!!theirs.failure !== !!ours.failure) return theirs.failure ? ours : theirs;
  if (serverKept(theirs) && settledHere(ours)) return ours;
  return theirs.content.length > ours.content.length ? theirs : ours;
}

// ── Two copies of one chat (#4581, #4638, #4639) ──
//
// A chat is read as turns: a message of the person and the reply to it. A turn is known by the mark of its message, never by its place or its
// text, so the same turn of two copies becomes one and a second "ok" stays a second one. What differs inside a turn is kept in it: other
// answers as answers, other versions (Edit & re-run) as versions, each with the chat that followed it. Merging a copy that is in already changes nothing.

type Marked = { content: string; mid?: string; at?: number };
interface Turn { user?: HistoryEntry; replies: HistoryEntry[] }
/** One version of a turn: `tail` is all that followed it. */
type Version = TurnBranch;

/** The mark of a message whose turn has none and that was sent before messages had a time: only its text tells which one it is. */
export const UNDATED = 'undated';
/** The mark of a message, or undefined. A message saved before marks existed is known by the time it was sent. */
export function markOf(e: Marked): string | undefined {
  if (e.mid) return e.mid === UNDATED ? undefined : e.mid;
  return e.at ? `t${e.at}` : undefined;
}
/** The mark a message keeps when it is sent again (Regenerate, Retry), since that gives it a new time. */
export const keptMark = (e: Marked): string => markOf(e) ?? UNDATED;

/** The server cuts a text past 2 million characters, so a copy of one can be shorter. */
const CUT_TEXT = 1_000_000;
const sameText = (a: string, b: string): boolean => a === b || (Math.min(a.length, b.length) >= CUT_TEXT && (a.startsWith(b) || b.startsWith(a)));

/** The mark alone is not enough: a copied or imported chat can hold one twice, and an edit gives the new text a new one. */
function sameMessage(a: Marked, b: Marked): boolean {
  if (!sameText(a.content, b.content)) return false;
  const x = markOf(a), y = markOf(b);
  if (x === undefined || y === undefined) return x === y;
  // A page from before marks saves a message without its mark; the time and the text are still there.
  return x === y || (!(a.mid && b.mid) && !!a.at && a.at === b.at);
}

/** The same value, whatever object holds it; a field that is undefined is a field that is not there. */
function equal(a: unknown, b: unknown): boolean {
  if (a === b) return true;
  if (typeof a !== 'object' || typeof b !== 'object' || !a || !b || Array.isArray(a) !== Array.isArray(b)) return false;
  if (Array.isArray(a)) return a.length === (b as unknown[]).length && a.every((v, i) => equal(v, (b as unknown[])[i]));
  const x = a as Record<string, unknown>, y = b as Record<string, unknown>;
  return Object.keys(x).every((k) => equal(x[k], y[k])) && Object.keys(y).every((k) => y[k] === undefined || x[k] !== undefined);
}

function turnsOf(list: readonly HistoryEntry[]): Turn[] {
  const turns: Turn[] = [];
  for (const e of list) {
    if (e.role === 'user') turns.push({ user: e, replies: [] });
    else if (turns.length) turns[turns.length - 1].replies.push(e);
    else turns.push({ replies: [e] });
  }
  return turns;
}
const entriesOf = (turns: readonly Turn[]): HistoryEntry[] => turns.flatMap((t) => (t.user ? [t.user, ...t.replies] : t.replies));

/** The versions of a turn; the one shown is followed by `rest`, whatever its stored copy says. */
function versionsOf(user: HistoryEntry, rest: HistoryEntry[]): { list: Version[]; live: number } {
  const shown: Version = {
    content: user.content, ...(user.skill ? { skill: user.skill } : {}), ...(Array.isArray(user.files) && user.files.length ? { files: user.files as string[] } : {}), ...(user.answers !== undefined ? { answers: user.answers, answer: user.answer ?? 0 } : {}),
    ...(user.mid ? { mid: user.mid } : {}), ...(user.at ? { at: user.at } : {}), tail: rest,
  };
  if (user.branches === undefined) return { list: [shown], live: 0 };
  const live = user.branch ?? 0;
  const list = [...user.branches] as Version[];
  list[live] = shown;
  return { list: list.filter(Boolean), live: list.slice(0, live).filter(Boolean).length };
}

/** A version as a chat of its own: its question, then what followed. */
function chatOf({ tail, ...message }: Version): Turn[] {
  return turnsOf([{ role: 'user', ...message }, ...(tail ?? [])]);
}
/** A version whose chat was merged: `chat` starts with its question. */
function withChat(v: Version, chat: Turn[]): Version {
  // A reply whose question is not known stands before it at most; it goes with the first question then.
  const at = Math.max(0, chat.findIndex((t) => !!t.user));
  const asked = { user: chat[at].user, replies: chat.slice(0, at + 1).flatMap((t) => t.replies) }, rest = chat.slice(at + 1);
  const { answers, answer } = asked.user!;
  return { ...v, ...(answers !== undefined ? { answers, answer } : {}), tail: synced(entriesOf([{ replies: asked.replies }, ...rest])) };
}

function sameTurn(a: Turn, b: Turn): boolean {
  if (!a.user || !b.user) return false;
  if (sameMessage(a.user, b.user)) return true;
  if (!a.user.branches && !b.user.branches) return false;
  const x = versionsOf(a.user, []).list, y = versionsOf(b.user, []).list;
  return x.some((v) => y.some((w) => sameMessage(v, w)));
}

/** Versions without a mark are told apart by the text and the reply that followed (the same text edited in twice makes two, #1616). */
function sameVersion(a: Version, b: Version): boolean {
  if (!sameMessage(a, b)) return false;
  if (markOf(a) !== undefined) return true;
  const firstReply = (v: Version) => chatOf(v)[0].replies.filter((e) => e.content.trim()).slice(0, 1);
  const x = firstReply(a), y = firstReply(b);
  // The reply may have been answered anew or switched since: then it is among the other one's answers.
  const among = (e: HistoryEntry, v: Version) => !!v.answers?.some((k) => k?.content === e.content);
  const shared = !!a.answers?.some((v) => !!v?.content && b.answers?.some((k) => k?.content === v.content));
  return shared || !x.length || !y.length || same(x[0], y[0]) || among(x[0], b) || among(y[0], a);
}

function lastWhere<T>(list: readonly T[], test: (item: T) => boolean): number {
  let i = list.length - 1;
  while (i >= 0 && !test(list[i])) i--;
  return i;
}

const COMPARE_MAX = 4_000_000;
/** Which turn of `theirs` each turn of `ours` is; -1 for none. First the messages whose mark stands once in each copy. Between those the rest is lined up in
 *  order: messages without a mark (sent before December 14) and marks that stand more than once. Past COMPARE_MAX comparisons what is left is kept from both. */
function matchTurns(theirs: Turn[], ours: Turn[]): number[] {
  const found = ours.map(() => -1);
  const marks = (t: Turn): (string | undefined)[] => (t.user ? versionsOf(t.user, []).list.map(markOf) : []);
  const places = (list: Turn[]) => {
    const at = new Map<string, number[]>();
    list.forEach((t, i) => marks(t).forEach((m, n, all) => { if (m && all.indexOf(m) === n) at.set(m, [...(at.get(m) ?? []), i]); }));
    return at;
  };
  const inTheirs = places(theirs), inOurs = places(ours);
  const times = (list: Turn[]) => {
    const at = new Map<number, number[]>();
    list.forEach((t, i) => { if (t.user?.at) at.set(t.user.at, [...(at.get(t.user.at) ?? []), i]); });
    return at;
  };
  const timesTheirs = times(theirs), timesOurs = times(ours);
  let last = -1;
  ours.forEach((o, i) => {
    if (!o.user) return;
    const single = marks(o).filter((m) => !!m && inOurs.get(m)!.length === 1 && inTheirs.get(m)?.length === 1).map((m) => inTheirs.get(m!)![0]);
    const timed = o.user.at && timesOurs.get(o.user.at)!.length === 1 ? timesTheirs.get(o.user.at) ?? [] : [];
    const hit = [...single, ...(timed.length === 1 ? timed : [])].find((k) => k > last && sameTurn(theirs[k], o));
    if (hit !== undefined) { found[i] = hit; last = hit; }
  });
  // A message with a mark of its own that the other copy lacks is new, and stands in nobody's way below.
  const open = (list: Turn[], other: Map<string, number[]>, sent: Map<number, number[]>, from: number, to: number, free: (i: number) => boolean) =>
    list.map((t, i) => ({ t, i })).slice(from, to).filter(({ t, i }) => !!t.user && free(i) && marks(t).some((m) => m === undefined || other.has(m) || sent.has(t.user!.at ?? -1)));
  const lineUp = (fromT: number, toT: number, fromO: number, toO: number) => {
    const x = open(theirs, inOurs, timesOurs, fromT, toT, () => true), y = open(ours, inTheirs, timesTheirs, fromO, toO, (i) => found[i] < 0);
    // The ends first, since an archived chat loses its start only; then the starts; in between the longest run of turns in the same order.
    const pair = (m: number, n: number) => sameTurn(x[m].t, y[n].t);
    let m1 = x.length, n1 = y.length, m0 = 0, n0 = 0;
    while (m1 > 0 && n1 > 0 && pair(m1 - 1, n1 - 1)) found[y[--n1].i] = x[--m1].i;
    while (m0 < m1 && n0 < n1 && pair(m0, n0)) found[y[n0++].i] = x[m0++].i;
    const rows = m1 - m0, cols = n1 - n0;
    if (rows <= 0 || cols <= 0 || rows * cols > COMPARE_MAX) return;
    const run = Array.from({ length: rows + 1 }, () => new Uint32Array(cols + 1));
    for (let r = 1; r <= rows; r++) for (let c = 1; c <= cols; c++) run[r][c] = pair(m0 + r - 1, n0 + c - 1) ? run[r - 1][c - 1] + 1 : Math.max(run[r - 1][c], run[r][c - 1]);
    for (let r = rows, c = cols; r > 0 && c > 0;) {
      if (pair(m0 + r - 1, n0 + c - 1) && run[r][c] === run[r - 1][c - 1] + 1) { found[y[n0 + --c].i] = x[m0 + --r].i; } else if (run[r - 1][c] >= run[r][c - 1]) r -= 1; else c -= 1;
    }
  };
  const anchors = found.map((m, i) => [m, i]).filter(([m]) => m >= 0);
  let fromT = 0, fromO = 0;
  for (const [m, i] of [...anchors, [theirs.length, ours.length]]) { if (m > fromT && i > fromO) lineUp(fromT, m, fromO, i); fromT = m + 1; fromO = i + 1; }
  // The archiving can part a question from its reply: that copy then starts with the reply, which stands before the first turn both have.
  if (theirs[0] && ours[0] && !theirs[0].user && !ours[0].user && equal(theirs[0].replies, ours[0].replies)) found[0] = 0;
  else if (theirs[0] && !theirs[0].user) {
    const next = found.indexOf(1);
    const at = next >= 0 ? next - 1 : lastWhere(ours, (o) => holds(o, theirs[0].replies));
    if (at >= 0 && found[at] < 0 && holds(ours[at], theirs[0].replies)) found[at] = 0;
  }
  if (ours[0] && !ours[0].user && found[0] < 0) {
    const next = found.length > 1 ? found[1] : -1;
    const at = next >= 0 ? next - 1 : lastWhere(theirs, (t) => holds(t, ours[0].replies));
    if (at >= 0 && !found.includes(at) && holds(theirs[at], ours[0].replies)) found[0] = at;
  }
  // Keep the order of both copies.
  let top = -1;
  return found.map((f) => { if (f < 0) return f; if (f <= top) return -1; top = f; return f; });
}
/** The turn has these replies, shown or among its answers. */
const holds = (turn: Turn, replies: HistoryEntry[]): boolean => replies.length > 0 && replies.every((e) => [...turn.replies, ...(turn.user?.answers ?? [])].some((v) => v?.content === e.content));

/** The turn waits for a new answer, and `reply`, the other copy's, is an older one: it is among the answers kept already, or its message was sent again since. */
function awaited(turn: Turn, other: Turn, reply: HistoryEntry): boolean {
  const u = turn.user;
  if (!u || turn.replies.length) return false;
  return !!u.answers?.some((v) => v?.content === reply.content) && (u.answer ?? 0) >= u.answers.length || (u.at ?? 0) > (other.user?.at ?? 0);
}

/** Where a turn stands. `last`: nothing follows it in either copy. `again`: the same message follows it, sent anew. `live`: see MergeOptions. */
interface Place { last: boolean; again: { theirs: boolean; ours: boolean }; live?: HistoryEntry }

/** One turn out of both copies' replies and answers. */
function mergeReplies(theirs: Turn, ours: Turn, user: HistoryEntry, { last, again, live }: Place): Turn {
  // The order stays as it is when one copy has all of the other's.
  const all = unionVariants(ours.user?.answers, theirs.user?.answers) ?? [];
  // The place of an answer that was only beginning when it was saved is no answer.
  const kept: ReplyVariant[] = (all.length === (ours.user?.answers?.length ?? 0) ? all : unionVariants(theirs.user?.answers, ours.user?.answers)!).filter((v) => !!v && (!!v.content || v.stopped || !!v.toolCalls?.length || !!v.ui));
  const has = (list: ReplyVariant[] | undefined, e: HistoryEntry) => !!list?.some((v) => v?.content === e.content);
  // The record of what a replaced reply had changed (#658) stands behind its message without a text, and may be one of several. It is no reply: both copies' stay.
  const isRecord = (e: HistoryEntry) => !e.content.trim() && !!e.toolCalls?.length && !e.stopped && !e.failure && e !== live;
  const words = (turn: Turn): HistoryEntry | undefined => { const some = turn.replies.filter((e) => !isRecord(e)); return some[some.length - 1]; };
  const recordsOf = (turn: Turn) => turn.replies.filter(isRecord);
  const paired = recordsOf(theirs); // one of theirs stands for one of ours, since two changes can look the same
  let records = [...recordsOf(theirs), ...recordsOf(ours).filter((e) => { const at = paired.findIndex((k) => equal(k, e)); if (at >= 0) paired.splice(at, 1); return at < 0; })];
  const t0 = words(theirs), o0 = words(ours);
  // Where one copy holds only the record: either its message was sent again (`again`), and the reply was replaced, or the record is all that copy saved of it.
  const onlyOurs = !!t0 && !o0 && recordsOf(ours).length > 0, onlyTheirs = !!o0 && !t0 && recordsOf(theirs).length > 0;
  const t = onlyOurs && again.ours ? undefined : t0, o = onlyTheirs && again.theirs ? undefined : o0;
  if (onlyOurs && t?.toolCalls?.length) records = recordsOf(theirs);
  if (onlyTheirs && o?.toolCalls?.length) records = recordsOf(ours);
  const versioned = theirs.user?.answers !== undefined || ours.user?.answers !== undefined;
  // One sending of a message makes one reply, so two copies of it are that reply, one of them cut short or still without its end.
  // Only a shorter start of the other one is told apart as such; two different texts are both kept.
  const partly = !!t && !!o && (t.content.startsWith(o.content) || o.content.startsWith(t.content));
  const oneRun = partly && !!theirs.user?.at && theirs.user.at === ours.user?.at && !has(theirs.user.answers, o) && !has(ours.user.answers, t);
  const cut = (e: HistoryEntry, by: HistoryEntry) => !!e.failure || !e.content.trim() || ((serverKept(e) || serverKept(by)) && (e.content.startsWith(by.content) || by.content.startsWith(e.content)));
  let shown: HistoryEntry | undefined;
  let left: HistoryEntry | undefined;
  if (t && o) {
    if (o === live) shown = o;
    else if (same(t, o) || oneRun || cut(t, o) || cut(o, t)) shown = has(ours.user?.answers, t) && !has(theirs.user?.answers, o) ? o : shownReply(t, o);
    else shown = versioned ? o : shownReply(t, o);
    left = shown === o ? t : o;
    if (oneRun || same(t, o)) {
      const other = left.content;
      if (other !== shown.content) { const n = kept.findIndex((v) => v?.content === other); if (n >= 0) kept.splice(n, 1); }
      left = undefined;
    }
  } else if (t) { if (awaited(ours, theirs, t)) left = t; else shown = t; }
  else if (o) { if (last && o !== live && awaited(theirs, ours, o)) left = o; else shown = o; }
  const reply = shown; // settled: the checks below may rely on it
  const extra = [...theirs.replies, ...ours.replies].filter((e) => !isRecord(e) && e !== words(theirs) && e !== words(ours) && !(reply && same(e, reply)));
  const replies: HistoryEntry[] = reply ? [reply, ...records] : records;
  const worth = (e: HistoryEntry) => !!e.content.trim() && !e.failure && !(reply && e !== reply && cut(e, reply)) && !(!reply && (e.stopped || serverKept(e)));
  const others = [...(left ? [left] : []), ...extra].filter((e) => worth(e) && !has(kept, e));
  if (!versioned && !others.length) return { user, replies };
  if (!versioned && reply && worth(reply) && !has(kept, reply)) kept.push(answerFrom(reply));
  for (const e of others) if (!has(kept, e)) kept.push(answerFrom(e));
  // `answer` names the answer shown (#4639): the next save writes what is shown into that place.
  let place = reply?.content.trim() ? kept.findIndex((v) => v?.content === reply.content) : -1;
  const mine = ours.user?.answers?.[ours.user.answer ?? 0];
  if (place >= 0 && mine && reply && reply === o && mine.content === reply.content) { const at = kept.lastIndexOf(mine); if (at >= 0) place = at; }
  if (place < 0 && reply && worth(reply) && reply !== live) { kept.push(answerFrom(reply)); place = kept.length - 1; }
  const answer = place >= 0 ? place : kept.length;
  const asBefore = user.answer === answer && user.answers?.length === kept.length && kept.every((v, n) => v === user.answers![n] || (!!v && v.content === user.answers![n]?.content));
  return { user: asBefore ? user : { ...user, answers: kept, answer }, replies };
}

/** Every turn of a chat with the texts of its replies and answers, also those that stand only in a version not shown. */
export function everyTurn(list: readonly HistoryEntry[]): { user: HistoryEntry; texts: string[] }[] {
  return turnsOf(list).flatMap(({ user, replies }) => {
    if (!user) return [];
    const texts = [...replies.map((e) => e.content), ...(user.answers ?? []).map((v) => v?.content ?? '')].filter(Boolean);
    const others = (user.branches ?? []).filter((v, n) => !!v && n !== (user.branch ?? 0));
    return [{ user, texts }, ...others.flatMap((v) => everyTurn(entriesOf(chatOf(v))))];
  });
}

/** `gone`: the message is in the chat's archive, with every one of these texts of its turn. Turns of which that is true throughout are left out at the start.
 *  `live`: the reply still being written; it is the one shown. */
export interface MergeOptions { gone?: (message: HistoryEntry, texts: string[]) => boolean; live?: HistoryEntry }

/** After an archiving one copy can start in the middle of the other's: with a turn that the other holds only in an earlier version of a question that is
 *  archived by now. Where that is: the turn and its version. */
function insideVersion(start: Turn | undefined, list: Turn[]): { turn: number; version: number } | null {
  if (!start) return null;
  const isStart = (t: Turn) => (start.user ? sameTurn(t, start) : holds(t, start.replies));
  for (let turn = 0; turn < list.length; turn++) {
    const u = list[turn].user;
    if (!u?.branches) continue;
    const { list: versions, live } = versionsOf(u, []);
    const version = versions.findIndex((v, n) => n !== live && chatOf(v).some((t) => isStart(t) || insideVersion(start, [t]) !== null));
    if (version >= 0) return { turn, version };
  }
  return null;
}

/** `list` with one version's chat put through `merge`; `show` makes that version the one shown. */
function withinVersion(list: Turn[], at: { turn: number; version: number }, merge: (chat: Turn[]) => Turn[], show: boolean): Turn[] {
  const { user, replies } = list[at.turn];
  const versions = versionsOf(user!, entriesOf([{ replies }, ...list.slice(at.turn + 1)]));
  const v = withChat(versions.list[at.version], merge(chatOf(versions.list[at.version])));
  const next = versions.list.map((w, n) => (n === at.version ? v : w));
  if (!show) return list.map((t, n) => (n === at.turn ? { ...t, user: { ...user!, branches: next, branch: versions.live } } : t));
  const [shown, ...rest] = chatOf(v);
  return [...list.slice(0, at.turn), { ...shown, user: { ...shown.user!, branches: next, branch: at.version } }, ...rest];
}

/** A message sent again has a new time. The later one stays: by it the server knows which message a reply it keeps belongs to. */
const lastSent = (a: HistoryEntry, b: HistoryEntry): { at?: number } => { const at = Math.max(a.at ?? 0, b.at ?? 0); return at ? { at } : {}; };

/** The turn is in the archive as it is here. One that is being answered anew is not. */
function isGone(turn: Turn, opts: MergeOptions): boolean {
  const u = turn.user;
  if (!u || !opts.gone || (u.answers !== undefined && (u.answer ?? 0) >= u.answers.length) || turn.replies.some((e) => e === opts.live)) return false;
  return everyTurn([u, ...turn.replies]).every(({ user, texts }) => opts.gone!(user, texts));
}

/** `beside`: the chat of a version that one copy does not show. No reply is on its way there, whatever that copy says. */
function mergeTurns(theirs: Turn[], ours: Turn[], opts: MergeOptions & { beside?: boolean }): Turn[] {
  const match = matchTurns(theirs, ours);
  if (match.every((m) => m < 0)) {
    const inside = { live: opts.live, beside: true }; // the chat inside a version is whole, whatever is archived
    const inOurs = insideVersion(theirs[0], ours);
    if (inOurs) {
      const kept = ours.filter((o, i) => i >= inOurs.turn || !isGone(o, opts));
      return withinVersion(kept, { ...inOurs, turn: inOurs.turn - (ours.length - kept.length) }, (chat) => mergeTurns(theirs, chat, inside), false);
    }
    const inTheirs = insideVersion(ours[0], theirs);
    if (inTheirs) return withinVersion(theirs, inTheirs, (chat) => mergeTurns(chat, ours, inside), true);
  }
  const out: Turn[] = [];
  const first = match.findIndex((m) => m >= 0), lastMatch = lastWhere(match, (m) => m >= 0);
  let t = 0;
  for (let i = 0; i < ours.length; i++) {
    const m = match[i];
    if (m < 0) {
      if (theirs.length && (first < 0 || i < first) && opts.gone && (ours[i].user ? isGone(ours[i], opts) : first >= 0)) continue;
      // The other device's new turns come first, then ours.
      if (first >= 0 && i > lastMatch) { while (t < theirs.length) out.push(theirs[t++]); }
      out.push(ours[i]);
      continue;
    }
    while (t < m) out.push(theirs[t++]);
    t = m + 1;
    const a = theirs[m], b = ours[i];
    const again = (list: Turn[], n: number) => !!list[n].user && list[n + 1]?.user?.content === list[n].user!.content;
    const place: Place = { last: !opts.beside && m === theirs.length - 1 && i === ours.length - 1, again: { theirs: again(theirs, m), ours: again(ours, i) }, live: opts.live };
    if (!a.user || !b.user) {
      // A question that is archived stays there, unless it was answered anew here.
      const asked = isGone(b, opts) ? undefined : b.user;
      out.push(asked ? mergeReplies({ user: { role: 'user', content: asked.content, at: asked.at }, replies: a.replies }, b, asked, place) : a);
      continue;
    }
    const unchanged = equal(a.replies, b.replies) && equal(a.user.answers, b.user.answers) && equal(a.user.answer, b.user.answer);
    if (!a.user.branches && !b.user.branches) {
      if (unchanged && equal(a.user, b.user)) { out.push(b); continue; }
      const adds = Object.keys(a.user).some((k) => !(k in b.user!)) || (a.user.at ?? 0) > (b.user.at ?? 0);
      out.push(mergeReplies(a, b, adds ? { ...a.user, ...b.user, ...lastSent(a.user, b.user) } : b.user, place));
      continue;
    }
    const restA = theirs.slice(m + 1), restB = ours.slice(i + 1);
    const x = versionsOf(a.user, entriesOf([{ replies: a.replies }, ...restA])), y = versionsOf(b.user, entriesOf([{ replies: b.replies }, ...restB]));
    const oneVersion = sameVersion(x.list[x.live], y.list[y.live]);
    // Of two versions, ours is the one shown, and nothing of theirs belongs to it.
    const versions = mergeVersions(x, y, oneVersion, opts);
    const user: HistoryEntry = { ...(oneVersion ? a.user : {}), ...b.user, ...(oneVersion ? lastSent(a.user, b.user) : {}), branches: versions.list, branch: versions.live };
    if (!oneVersion) {
      // The other copy may hold ours among its versions, with turns that came since.
      const { answers, answer, tail } = versions.list[versions.live];
      return [...out, ...turnsOf([{ ...user, ...(answers !== undefined ? { answers, answer } : {}) }, ...tail])];
    }
    out.push(unchanged ? { user, replies: b.replies } : mergeReplies(a, b, user, place));
  }
  if (first < 0 && !out.length) return theirs;
  // Nothing in common: theirs, then ours.
  return first < 0 ? [...theirs, ...out] : [...out, ...theirs.slice(t)];
}

function mergeVersions(x: { list: Version[]; live: number }, y: { list: Version[]; live: number }, oneVersion: boolean, opts: MergeOptions): { list: Version[]; live: number } {
  const list = [...x.list];
  const taken = new Set<number>();
  let live = -1;
  // The two are the same version, so their questions are one, whatever each copy knows it by.
  const one = (v: Version): Turn[] => { const [asked, ...rest] = chatOf(v); return [{ ...asked, user: { ...asked.user!, mid: 'one' } }, ...rest]; };
  const join = (a: Version, b: Version): Version => withChat({ ...a, ...b }, mergeTurns(one(a), one(b), { live: opts.live, beside: true }));
  if (oneVersion) { taken.add(x.live); live = x.live; list[x.live] = y.list[y.live]; }
  y.list.forEach((v, n) => {
    if (oneVersion && n === y.live) return;
    const exact = (a: Version) => sameVersion(a, v) && sameTail(a.tail ?? [], v.tail ?? []);
    let i = list.findIndex((a, k) => !taken.has(k) && exact(a));
    if (i < 0) i = list.findIndex((a, k) => !taken.has(k) && sameVersion(a, v));
    if (i < 0) { i = list.length; list.push(v); } else list[i] = join(list[i], v);
    taken.add(i);
    if (n === y.live) live = i;
  });
  return { list, live };
}

/** The stored copy of each turn's shown version, brought up to date. What followed that version is the chat itself and is not stored a second time: such a
 *  message would change with every new one, and the server could not tell that it is in the archive already. While older pages are open: see `forOldPages`. */
export function synced(list: HistoryEntry[]): HistoryEntry[] {
  return list.map((e) => {
    if (e.role !== 'user' || !e.branches) return e;
    const { list: versions, live } = versionsOf(e, []);
    return { ...e, branches: versions, branch: live };
  });
}

/** The chat as it is sent to the server: with each shown version, a copy of what followed it. A page from before Release 45 needs that copy to see that its own
 *  chat went on differently; without it, it drops its own last answer. Can go once no such page is open any more. */
export const forOldPages = (list: HistoryEntry[]): HistoryEntry[] => list.map((e, at) => (
  e.role === 'user' && e.branches ? { ...e, branches: e.branches.map((v, n) => (v && n === (e.branch ?? 0) ? { ...v, tail: list.slice(at + 1) } : v)) } : e));

/** Merge the server's copy of a chat with ours. Every message, answer and version of both is in the result once, each answer with its question.
 *  What this page shows stays shown; the other device's new turns come before ours. */
export function mergeTranscripts(theirs: HistoryEntry[], ours: HistoryEntry[], opts: MergeOptions = {}): HistoryEntry[] {
  if (equal(theirs, ours)) return ours;
  const merged = synced(entriesOf(mergeTurns(turnsOf(theirs), turnsOf(ours), opts)));
  for (const list of [ours, theirs]) if (merged.length === list.length && merged.every((e, i) => e === list[i])) return list;
  return merged;
}

/** Two lists that hold the same chat. */
export const sameChat = (a: readonly HistoryEntry[], b: readonly HistoryEntry[]): boolean => equal(a, b);

/** #4581: whether `theirs` lacks turns at the start that the server is known to have had: they were archived, or the chat was changed by a page
 *  that cannot say so. The caller asks the server which. */
export function lacksStart(theirs: HistoryEntry[], ours: HistoryEntry[], had: (message: HistoryEntry) => boolean): boolean {
  const mine = turnsOf(ours), stored = turnsOf(theirs);
  const match = matchTurns(stored, mine);
  const first = match.findIndex((m) => m >= 0);
  // A copy that starts with a reply lacks the question of that one, too.
  const upTo = first < 0 ? mine.length : match[first] === 0 && !stored[0].user ? first + 1 : first;
  return mine.slice(0, upTo).some((t) => !!t.user && had(t.user));
}

/** #1516: true when the saved copy is the transcript on screen plus newer turns (another tab added them).
 *  A copy that diverges, or that is no longer than what is shown, is not adopted. */
export function savedCopyExtends(shown: HistoryEntry[], saved: HistoryEntry[]): boolean {
  return saved.length > shown.length && shown.every((entry, i) => same(entry, saved[i]));
}

/** #2580: true when the saved copy is the transcript on screen with its last reply, shown here as a bare blank (no
 *  text, not stopped, paused or failed), now written: another tab ran that turn. Later turns may follow it. Only
 *  for a chat this tab saw waiting for an approval in another tab; anywhere else a blank stays as it is. */
export function savedCopyFillsReply(shown: HistoryEntry[], saved: HistoryEntry[]): boolean {
  const n = shown.length;
  if (n === 0 || saved.length < n) return false;
  const written = saved[n - 1];
  const done = written.role === 'assistant' && (!!written.content.trim() || !!written.paused || written.stopped === true || !!written.failure);
  return bareBlankReply(shown[n - 1]) && done && shown.slice(0, -1).every((entry, i) => same(entry, saved[i]));
}

/** #2580: a reply with nothing in it yet: no text, and not stopped, paused or failed (those are finished blanks). */
export function bareBlankReply(entry: HistoryEntry | undefined): boolean {
  return !!entry && entry.role === 'assistant' && !entry.content.trim() && !entry.stopped && !entry.paused && !entry.failure;
}
