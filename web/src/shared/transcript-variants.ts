// The transcript as saved and loaded, and the alternatives kept by Regenerate and Edit & re-run (#1517).
// Pure: no React, no fetch. The model is sent only the active path (the messages as they are shown),
// because each message's own content is the answer or version on screen; stored alternatives never
// reach a request.
//
// Data model (saved as opaque fields of the history entries, so noevia-core keeps them unchanged):
// - Regenerate: the user turn holds `answers` (every answer it has had) and `answer` (the one shown).
//   The assistant message after the turn is the shown answer.
// - Edit & re-run: the edited user turn holds `branches` (every version of the turn, each with the chat
//   that followed it) and `branch` (the version shown). The live messages are the shown version's chat.

import type { HistoryEntry, Message, MessageStats, ReplyVariant, TurnBranch } from './types';
import { persistableMessage, storedFailure, storedPause } from './applied-writes';
import { interruptedFlag, storedInterrupted } from './interrupted-reply';
import { settleToolCalls } from './tool-call-state';
import { isRouteTarget } from './route-target';
import { capVariants } from './variant-cap';
import { parseFallbacks } from './route-fallbacks';
import { parseAnsweredBy, parseOverflow } from './answered-by';
import { genUiSwitchOn, readUi, savedUi, uiFieldsOf } from './genui-answer';

/** noevia#4498: a reply's figures as they are saved: the usage totals and what the tab that watched
 *  the reply holds in `replyExtras` (#4713). */
function savedStats(m: Message): MessageStats | undefined {
  const figures = Object.fromEntries(EXTRAS.map((k) => [k, m.replyExtras?.[k]]).filter(([, v]) => typeof v === 'number'));
  return Object.keys(figures).length ? { ...m.stats, ...figures } : m.stats;
}
const EXTRAS = ['firstTokenSeconds', 'mtpRate', 'contextUsed', 'contextSize'] as const;

/** #4713: a saved reply's figures back in `replyExtras`, so its line reads as it did when the reply finished. */
function shownExtras(stats: MessageStats | undefined): Message['replyExtras'] {
  const figure = (k: (typeof EXTRAS)[number]) => { const v = stats?.[k]; return typeof v === 'number' && Number.isFinite(v) && v >= 0 ? v : null; };
  if (EXTRAS.every((k) => figure(k) === null)) return undefined;
  return { firstTokenSeconds: figure('firstTokenSeconds'), mtpRate: figure('mtpRate'), contextUsed: figure('contextUsed'), contextSize: figure('contextSize') };
}

/** The longest note read back from a saved reply (the server's own are one or two sentences). */
const STORED_WARNING_MAX = 1000;
/** noevia#4498: the note of a saved reply: a non-empty string, bounded. Anything else is no note. */
function storedWarning(v: unknown): string | undefined {
  return typeof v === 'string' && v.trim() ? v.trim().slice(0, STORED_WARNING_MAX) : undefined;
}

/** The names of the files a saved message was sent with: at most 100, each a file name long. Anything else is none. */
function storedFiles(v: unknown): string[] {
  return Array.isArray(v) ? v.filter((n): n is string => typeof n === 'string' && n.trim() !== '' && n.length <= 255).slice(0, 100) : [];
}

/** One saved history entry as a message. Used when the transcript loads, when another device's copy
 *  is merged in, and when a stored version of a turn is shown again. */
export function messageFromEntry(h: HistoryEntry, id: string): Message {
  // #291: the answered-by chip and the busy notice come back with a reloaded reply; anything malformed shows nothing.
  const answeredBy = h.role === 'assistant' ? parseAnsweredBy(h.answeredBy) : null;
  const overflow = h.role === 'assistant' ? parseOverflow(h.overflow) : null;
  return {
    id,
    role: h.role,
    content: h.content,
    senderLabel: h.model,
    // #3867: when the message was sent; kept so a reload replays the same stamp (same bytes, same prefix cache).
    ...(typeof h.at === 'number' && h.at > 0 ? { at: h.at } : {}),
    ...(h.role === 'user' && typeof h.mid === 'string' && h.mid ? { mid: h.mid } : {}),
    routingDecision: h.routingDecision,
    ...(h.role === 'assistant' && parseFallbacks(h.routeFallbacks).length ? { routeFallbacks: parseFallbacks(h.routeFallbacks) } : {}),
    ...(isRouteTarget(h.routeTarget) ? { routeTarget: h.routeTarget } : {}),
    ...(answeredBy ? { answeredBy } : {}),
    ...(overflow ? { overflow } : {}),
    reasoning: h.reasoning,
    reasoningMs: h.reasoningMs,
    toolCalls: settleToolCalls(h.toolCalls),
    stats: h.stats,
    ...(h.role === 'assistant' && shownExtras(h.stats) ? { replyExtras: shownExtras(h.stats) } : {}),
    ...(h.role === 'assistant' && storedWarning(h.warning) ? { warning: storedWarning(h.warning) } : {}),
    coworkTask: h.coworkTask,
    sources: h.sources,
    ...(h.role === 'user' && h.skill ? { skill: h.skill } : {}),
    ...(h.role === 'user' && storedFiles(h.files).length ? { files: storedFiles(h.files) } : {}),
    ...(h.role === 'assistant' && storedPause(h) ? { paused: storedPause(h) } : {}),
    ...(storedInterrupted(h) ? { interrupted: true } : {}),
    ...(h.role === 'assistant' && h.stopped === true ? { stopped: true } : {}),
    ...(storedFailure(h) ? { error: true, failure: storedFailure(h), ...((h.failureAction === 'auto-roles' || h.failureAction === 'chat-model') ? { failureAction: h.failureAction as 'auto-roles' | 'chat-model' } : {}) } : {}),
    ...(h.role === 'user' && h.answers !== undefined ? { answers: h.answers, answer: h.answer } : {}),
    ...(h.role === 'user' && h.branches !== undefined ? { branches: h.branches, branch: h.branch } : {}),
    ...uiFieldsOf(h),
  };
}

/** A message as the transcript saves it. Callers pass only messages that are saved (see entriesFor). */
function entryOf(m: Message): HistoryEntry {
  return {
    role: m.role,
    content: m.content,
    model: m.senderLabel,
    ...(typeof m.at === 'number' && m.at > 0 ? { at: m.at } : {}),
    ...(m.role === 'user' && m.mid ? { mid: m.mid } : {}),
    routingDecision: m.routingDecision,
    ...(m.role === 'assistant' && m.routeFallbacks?.length ? { routeFallbacks: m.routeFallbacks } : {}),
    ...(m.routeTarget ? { routeTarget: m.routeTarget } : {}),
    // #291: kept on the client's save too, so its own save never drops what the server stored on the reply.
    ...(m.role === 'assistant' && m.answeredBy ? { answeredBy: m.answeredBy } : {}),
    ...(m.role === 'assistant' && m.overflow ? { overflow: m.overflow } : {}),
    reasoning: m.reasoning || undefined,
    reasoningMs: m.reasoningMs,
    toolCalls: m.toolCalls && m.toolCalls.length ? m.toolCalls : undefined,
    stats: savedStats(m),
    ...(m.role === 'assistant' && m.warning ? { warning: m.warning } : {}),
    coworkTask: m.coworkTask,
    sources: m.sources && m.sources.length ? m.sources : undefined,
    skill: m.role === 'user' ? m.skill : undefined,
    ...(m.role === 'user' && storedFiles(m.files).length ? { files: storedFiles(m.files) } : {}),
    paused: m.role === 'assistant' ? m.paused : undefined,
    interrupted: interruptedFlag(m),
    stopped: m.role === 'assistant' && m.stopped === true ? true : undefined,
    failure: m.role === 'assistant' && m.error === true ? m.failure : undefined,
    ...(m.role === 'assistant' && m.error === true && (m.failureAction === 'auto-roles' || m.failureAction === 'chat-model') ? { failureAction: m.failureAction } : {}),
    ...(m.role === 'user' && m.answers !== undefined ? { answers: m.answers, answer: m.answer } : {}),
    ...(m.role === 'user' && m.branches !== undefined ? { branches: m.branches, branch: m.branch } : {}),
    ...(m.role === 'assistant' && m.ui ? { ui: savedUi(m.ui, genUiSwitchOn()) } : {}),
    ...(m.role === 'user' && m.uiAnswer ? { uiAnswer: m.uiAnswer } : {}),
  };
}

/** The transcript as it is saved: every turn's stored alternatives brought up to date with what it
 *  shows now, and a failed reply left out (unless it saved changes, see persistableMessage). */
export function entriesFor(messages: Message[]): HistoryEntry[] {
  return syncTurns(messages)
    .map(persistableMessage)
    .filter((m): m is Message => m !== null)
    .map(entryOf);
}

/** What a re-run replaces, for the alternatives it keeps (#1517): a Regenerate keeps the turn's answer that it
 *  replaces (`reply`), an Edit & re-run keeps the version of the turn and the chat that followed it (`tail`). */
export type VariantSource = { kind: 'answer'; user: Message; reply: Message | undefined } | { kind: 'branch'; user: Message; tail: Message[] };

/** The answer a message shows, as one stored alternative. */
export function answerOf(m: Message): ReplyVariant {
  return {
    content: m.content,
    ...(m.reasoning ? { reasoning: m.reasoning } : {}),
    ...(m.reasoningMs !== undefined ? { reasoningMs: m.reasoningMs } : {}),
    ...(m.toolCalls?.length ? { toolCalls: m.toolCalls } : {}),
    ...(savedStats(m) ? { stats: savedStats(m) } : {}),
    ...(m.warning ? { warning: m.warning } : {}),
    ...(m.senderLabel ? { senderLabel: m.senderLabel } : {}),
    ...(m.answeredBy?.kind === 'account' ? { answeredBy: m.answeredBy } : {}),
    ...(m.routingDecision ? { routingDecision: m.routingDecision } : {}),
    ...(m.routeFallbacks?.length ? { routeFallbacks: m.routeFallbacks } : {}),
    ...(m.sources?.length ? { sources: m.sources } : {}),
    ...(m.role === 'assistant' && m.stopped === true ? { stopped: true as const } : {}),
    ...(m.role === 'assistant' && m.ui ? { ui: savedUi(m.ui, genUiSwitchOn()) } : {}),
  };
}

/** Only a sign-in is kept with a stored answer; the cloud chip is not. */
function accountOf(raw: unknown): Message['answeredBy'] {
  const by = parseAnsweredBy(raw);
  return by?.kind === 'account' ? by : undefined;
}

/** The fields a stored answer puts on the message that shows it. Every answer field is set (undefined
 *  when the stored answer has none), so nothing of the answer shown before survives a switch. */
export function answerFields(v: ReplyVariant): Partial<Message> {
  return {
    content: v.content,
    reasoning: v.reasoning,
    reasoningMs: v.reasoningMs,
    toolCalls: v.toolCalls,
    stats: v.stats,
    replyExtras: shownExtras(v.stats),
    senderLabel: v.senderLabel,
    routingDecision: v.routingDecision,
    routeFallbacks: v.routeFallbacks,
    sources: v.sources,
    error: undefined,
    warning: storedWarning(v.warning),
    paused: undefined,
    interrupted: undefined,
    stopped: v.stopped === true ? true : undefined,
    routeTarget: undefined,
    answeredBy: accountOf(v.answeredBy),
    overflow: undefined,
    coworkTask: undefined,
    ui: readUi(v.ui),
    uiAnswered: undefined,
    uiAnswerPending: undefined,
    uiClosed: undefined,
    uiLive: undefined,
  };
}

/** The stored answers of a user turn, with the answer shown (`reply`, the message after it) brought up to date. */
export function syncedAnswers(user: Message, reply: Message | undefined): ReplyVariant[] {
  const list = [...(user.answers ?? [])];
  const slot = user.answer ?? 0;
  // #658: a record of saved changes has no text. It never replaces a stored answer that has some.
  if (reply?.role === 'assistant' && !reply.error && (reply.content.trim() || !list[slot]?.content.trim())) list[slot] = answerOf(reply);
  return list;
}

/** Regenerate: the answers a turn keeps before its reply is replaced, and the slot for the new one. Its versions stay with it. */
export function answersBeforeRegenerate(user: Message, reply: Message | undefined): Pick<Message, 'answers' | 'answer' | 'branches' | 'branch'> {
  // #1517: the new reply takes the next slot, so only the newest nine stored answers stay with it.
  const all = syncedAnswers(user, reply);
  const answers = capVariants(all, all.length).list;
  return { answers, answer: answers.length, ...(user.branches !== undefined ? { branches: user.branches, branch: user.branch } : {}) };
}

/** The stored versions of a user turn, with the version shown (and the chat after it, `tail`) brought up to date. */
export function syncedBranches(user: Message, tail: Message[]): TurnBranch[] {
  const answers = user.answers !== undefined ? syncedAnswers(user, tail[0]) : undefined;
  const list = [...(user.branches ?? [])];
  list[user.branch ?? 0] = {
    content: user.content,
    ...(user.mid ? { mid: user.mid } : {}),
    ...(user.at ? { at: user.at } : {}),
    ...(user.skill ? { skill: user.skill } : {}),
    ...(storedFiles(user.files).length ? { files: storedFiles(user.files) } : {}),
    ...(answers !== undefined ? { answers, answer: user.answer ?? 0 } : {}),
    tail: entriesFor(tail),
  };
  return list;
}

/** Edit & re-run: the versions a turn keeps before it is replaced by the edited one, and the slot for the new one.
 *  `tail` is everything that followed the turn, which the edit drops from the live chat. */
export function branchesBeforeEdit(user: Message, tail: Message[]): Pick<Message, 'branches' | 'branch'> {
  // #1517: the edited version takes the next slot, so only the newest nine stored versions stay with it.
  const all = syncedBranches(user, tail);
  const branches = capVariants(all, all.length).list;
  return { branches, branch: branches.length };
}

/** How many answers a turn has, for its switcher (1 means no switcher). */
export function answerCount(user: Message | undefined): number {
  return user?.role === 'user' && user.answers !== undefined ? Math.max(user.answers.length, (user.answer ?? 0) + 1) : 1;
}

/** How many versions a user turn has, for its switcher (1 means no switcher). */
export function branchCount(user: Message | undefined): number {
  return user?.role === 'user' && user.branches !== undefined ? Math.max(user.branches.length, (user.branch ?? 0) + 1) : 1;
}

/** Shows another stored answer for the turn at `index`. Returns the messages with that answer in place,
 *  or null when there is nothing to change. */
export function selectAnswer(messages: Message[], index: number, next: number): Message[] | null {
  const user = messages[index];
  const reply = messages[index + 1];
  if (!user || user.role !== 'user' || reply?.role !== 'assistant' || user.answers === undefined) return null;
  if (next === (user.answer ?? 0)) return null;
  const list = syncedAnswers(user, reply);
  const target = list[next];
  if (!target) return null;
  return [
    ...messages.slice(0, index),
    { ...user, answers: list, answer: next },
    { ...reply, ...answerFields(target) },
    ...messages.slice(index + 2),
  ];
}

/** Shows another stored version of the user turn at `index`, with the chat that followed it. Returns the
 *  messages from that turn on, or null when there is nothing to change. */
export function selectBranch(messages: Message[], index: number, next: number, newId: () => string): Message[] | null {
  const user = messages[index];
  if (!user || user.role !== 'user' || user.branches === undefined) return null;
  if (next === (user.branch ?? 0)) return null;
  const list = syncedBranches(user, messages.slice(index + 1));
  const target = list[next];
  if (!target) return null;
  const updated: Message = {
    ...user,
    content: target.content,
    mid: target.mid,
    at: target.at,
    skill: target.skill,
    // An edit takes the files along, so a version saved without their names had the same ones.
    files: storedFiles(target.files).length ? storedFiles(target.files) : user.files,
    answers: target.answers,
    answer: target.answer,
    branches: list,
    branch: next,
  };
  return [...messages.slice(0, index), updated, ...target.tail.map((h) => messageFromEntry(h, newId()))];
}

/** After a load or a merge: a turn whose new answer never finished (it failed, or the page closed) has no reply
 *  after it. It shows the last answer it had instead, so the saved answers are not hidden, and its switcher
 *  points at that one. A turn whose answer is there is left alone. */
export function withStoredAnswers(messages: Message[], newId: () => string): Message[] {
  const out: Message[] = [];
  messages.forEach((m, i) => {
    if (m.role !== 'user' || m.answers === undefined || messages[i + 1]?.role === 'assistant' || m.answers.length === 0) {
      out.push(m);
      return;
    }
    const shown = Math.min(m.answer ?? m.answers.length, m.answers.length - 1);
    out.push({ ...m, answer: shown }, { id: newId(), role: 'assistant', content: '', ...answerFields(m.answers[shown]) });
  });
  return out;
}

/** Brings every turn's stored alternatives up to date with the messages shown. */
function syncTurns(messages: Message[]): Message[] {
  return messages.map((m, i) => {
    if (m.role !== 'user') return m;
    let next = m;
    if (m.answers !== undefined) next = { ...next, answers: syncedAnswers(m, messages[i + 1]) };
    // What followed the shown version is the chat itself; it is not saved a second time (transcript-merge.ts `synced`).
    if (m.branches !== undefined) next = { ...next, branches: syncedBranches(next, messages.slice(i + 1, i + 2)).map((v, n) => (v && n === (m.branch ?? 0) ? { ...v, tail: [] } : v)) };
    return next;
  });
}
