import { decideToolApproval, fetchChatHistoryRevision, saveChatHistory, startCodeTask, stopChatTurn, streamChat, type StoppedSave } from '../../shared/api';
import { safeSession } from '../../shared/safe-storage';
import { webModeRequest } from './chat-tools';
import { parseAnsweredBy, parseOverflow } from '../../shared/answered-by';
import { turnImageIdsToSend } from '../../shared/turn-images';
import { storablePin } from '../../shared/skill-pin-store';
import type { SkillPin } from '../../shared/api-contract';
import { notifyIfAway } from '../../shared/notify';
import { declinedNames, modelHistory } from '../../shared/applied-writes';
import { deriveChatTitle, titleAfterSend, adoptGeneratedTitle } from '../../shared/chat-title';
import { STOPPED_SENDER, CODE_TASK_SENDER, statusDetail } from '../../shared/chat-labels';
import { endsQueue, isPrefill, parseQueueEvent } from './inference-queue';
import { WIRE_CODE_TASK_MODE } from '../../shared/legacy-wire-names';
import { codeTaskStartFailure, failedReply, failureCopy, isChatModelRefusal } from '../../shared/failure-copy';
import { startFailureText } from '../lib/task-start-failure';
import { t as sharedT } from '../../shared/i18n';
import '../i18n/chat';
import { t } from '../i18n';
import type { ResendOutcome } from '../../shared/regenerate';
import { finishedToolCall, pendingToolCall, resultSlot, settleReply } from '../../shared/tool-call-state';
import { fromServerStart, mergeTranscripts, sameSent } from '../../shared/transcript-merge';
import { declineOnStop } from '../../shared/stop-approvals';
import { contextMeterFromEvent, utf8Bytes } from '../../shared/context-meter';
import { isRouteTarget } from '../../shared/route-target';
import { fallbacksFromMeta, staleRolesOf } from '../../shared/route-fallbacks';
import { staleRolesSentence } from '../lib/route-fallback-note';
import { replyExtrasFromUsage } from '../lib/reply-stats';
import { readUi, readUiAnswer, uiAnswerRefusal, type UiAnswer } from '../../shared/genui-answer';
import {
  answersBeforeRegenerate, branchesBeforeEdit, entriesFor, messageFromEntry, withStoredAnswers,
  type VariantSource,
} from '../../shared/transcript-variants';
import type { ChatMeta, Message, ReplyPause, ToolCallView } from '../../shared/types';
import { metaFields, requestFields, type ChatModelChoice } from '../lib/chat-model-choice';
import { loopDepthRequest } from '../../shared/loop-adapter';
import { clientTimeFields } from '../../shared/turn-time';
import { loopDepthForTurn } from './loop-depth';
import { rememberServerCopy } from './server-copy';
import { markChatStreaming, registerChatStreamClearer, resetStreamingState } from './streaming-state';
import type { ChatRow } from './workspace';

export const uid = () => `${Date.now()}-${Math.random().toString(36).slice(2, 8)}`;
const TOOL_RESULT_LIMIT = 4000;


// Per-browser-session memory only: on another device a turn-1 edit keeps the old generated title (server replaceable_title is the long-term fix).
const AUTO_TITLES_KEY = 'noevia:auto-titles';
const AUTO_TITLES_CAP = 200;
const autoTitles = new Map<string, string>();

function readStoredAutoTitles(): Record<string, string> {
  try {
    const raw = safeSession.get(AUTO_TITLES_KEY);
    if (!raw) return {};
    const parsed = JSON.parse(raw);
    return parsed && typeof parsed === 'object' && !Array.isArray(parsed) ? parsed as Record<string, string> : {};
  } catch {
    return {};
  }
}

function writeStoredAutoTitles(map: Record<string, string>): void {
  try {
    const keys = Object.keys(map);
    if (keys.length > AUTO_TITLES_CAP) {
      for (const k of keys.slice(0, keys.length - AUTO_TITLES_CAP)) delete map[k];
    }
    safeSession.set(AUTO_TITLES_KEY, JSON.stringify(map));
  } catch {
    // ignore storage errors
  }
}

/** #4105: records a server-generated title for `chatId` so editing turn 1 knows the title was automatic, not manual. */
export function rememberGeneratedTitle(chatId: string, title: string): void {
  if (!chatId || !title) return;
  autoTitles.set(chatId, title);
  const stored = readStoredAutoTitles();
  stored[chatId] = title;
  writeStoredAutoTitles(stored);
}

/** #4105: returns the last server-generated title recorded for `chatId`, if any. */
export function getGeneratedTitle(chatId: string): string | null {
  if (!chatId) return null;
  const cached = autoTitles.get(chatId);
  if (cached) return cached;
  const stored = readStoredAutoTitles();
  const val = stored[chatId];
  if (typeof val === 'string' && val) {
    autoTitles.set(chatId, val);
    return val;
  }
  return null;
}

/** #4105: forgets any recorded automatic title (e.g. after a manual rename or turn-1 title reset). */
export function clearGeneratedTitle(chatId: string): void {
  if (!chatId) return;
  autoTitles.delete(chatId);
  const stored = readStoredAutoTitles();
  if (chatId in stored) {
    delete stored[chatId];
    writeStoredAutoTitles(stored);
  }
}

/** `files` and `turnImageIds` are the message's attachments (shown on it, and the pictures the model looks at). */
export interface Turn { resend?: ResendOutcome; variantOf?: VariantSource; files?: string[]; turnImageIds?: string[]; /** C27: a one-line note shown with the reply (a Task that fell back to Chat). */ notice?: string | null; /** C28: one reviewed skill version for this message (`skill_<id>@<sha256>`); Retry, Regenerate and Edit send the same one again. */ skill?: SkillPin; /** This turn answers a card (plan §5); its text is the readable line. */ uiAnswer?: UiAnswer }

/** What became of a send. `started` is false when nothing was sent (a reply was already streaming, or the chat takes no more messages).
 *  `refused`: a card answer the server refused, or that never reached it, before any reply began. The turn is then taken back out of
 *  the chat (nothing of it was saved), so the card can be answered again or shows why not. */
export interface StreamOutcome { started: boolean; refused?: { code?: string; message: string } }

export interface ChatStreamSnapshot {
  messages: Message[];
  streaming: boolean;
  saveError: string | null;
}

/** web#301: one chat turn as the server answered it. `kept` (the stream's 'detach' event) means the server runs the turn to
 *  its end and saves its reply itself, so this page never saves that reply. `stopping` is a kept turn's Stop on its way:
 *  the fetch is aborted only after it. */
interface Run { kept: boolean; stopping: Promise<void> | null; keptSince: number | null; /** noevia-rs#1034: the turn's name, whether its request has gone out and whether any of its answer has arrived. */ turnId: string; sent: boolean; answered: boolean; /** #3546: true while the SSE loop is still reading post-done events (such as `title`). */ readingStream: boolean }

interface ChatStreamEntry {
  chatId: string;
  controller: AbortController | null;
  runToken: symbol | null;
  run: Run | null;
  messages: Message[];
  streaming: boolean;
  streamingReplyId: string | null;
  revision: string | null;
  saveQueue: Promise<void>;
  pendingSaves: number;
  saveError: string | null;
}

type UpsertChatFn = (projectId: string | null, chatId: string, make: (existing: ChatMeta | undefined) => ChatMeta) => Promise<void>;
type PatchChatFn = (chat: ChatRow, patch: Partial<ChatMeta>) => Promise<void>;

// Module-level background stream registry keyed by chatId so streams and their history saves outlive Chat unmounts and chat switches.
const entries = new Map<string, ChatStreamEntry>();
const snapshots = new Map<string, ChatStreamSnapshot>();
const listeners = new Map<string, Set<() => void>>();
const viewers = new Map<string, number>();
// #311: chats the server refused to save more of (413). Nothing more is saved or sent in them for the rest of
// this page's life; the chat view offers a new chat instead. A reload forgets this, and the next save is refused again.
const tooLong = new Set<string>();

// web#301: chats whose last turn the server kept (noevia-rs#931) and has not been read back from its saved copy yet. Kept in
// sessionStorage too, so a reload of this tab knows the turn may still be running and waits for the server's save.
export interface KeptTurn {
  /** The turn's user message: while the saved transcript still ends with it, the server has not saved the reply. */
  message: string;
  /** The reply as far as this tab saw it when the page went away (shown until the saved copy arrives). */
  partial: string;
  /** The turn's `done` arrived here: the reply on screen is whole, and the server's save is due at once. */
  finished: boolean;
  /** The turn ended while this tab was connected (`done`, an error, the stream closing, or an answered Stop): the server's
   *  save is due at once, or there is none (a turn that ended before any text keeps nothing), so it is waited for only briefly. */
  ended: boolean;
  /** When the turn ended here: the short wait is timed from this, not from `since` (a kept turn can run for minutes). */
  endedAt?: number;
  since: number;
  /** noevia-rs#1034: the turn's name. */
  turn?: string;
  /** noevia-rs#1034: nothing of the answer had arrived: whether the server has the turn at all is asked while waiting. */
  unanswered?: boolean;
  /** web#364: the turn was sent from another tab or device, so this page has no name for it: the server is asked whether
   *  the chat has a turn running while waiting. */
  elsewhere?: boolean;
  /** noevia#4497: the server answered the Stop and said that the reply is not saved (yet). When it never turns up, the copy shown
   *  here is the only one, so it is saved instead of being dropped. */
  unsaved?: boolean;
}
const KEPT_KEY = 'noevia:kept-turn:';
const keptTurns = new Map<string, KeptTurn | null>();

function keptFromStorage(chatId: string): KeptTurn | null {
  try {
    const raw = safeSession.get(KEPT_KEY + chatId);
    if (!raw) return null;
    const v = JSON.parse(raw) as Partial<KeptTurn>;
    if (typeof v?.message !== 'string' || typeof v.since !== 'number') return null;
    return { message: v.message, partial: typeof v.partial === 'string' ? v.partial : '', finished: v.finished === true, ended: v.ended === true || v.finished === true, ...(typeof v.endedAt === 'number' ? { endedAt: v.endedAt } : {}), since: v.since, ...(typeof v.turn === 'string' ? { turn: v.turn } : {}), ...(v.unanswered === true ? { unanswered: true } : {}), ...(v.elsewhere === true ? { elsewhere: true } : {}), ...(v.unsaved === true ? { unsaved: true } : {}) };
  } catch { return null; }
}

/** The chat's kept turn that has not been read back from the server's copy, or null. */
export function keptTurnOf(chatId: string): KeptTurn | null {
  if (!keptTurns.has(chatId)) keptTurns.set(chatId, keptFromStorage(chatId));
  return keptTurns.get(chatId) ?? null;
}

export function isKeptTurnPending(chatId: string): boolean {
  return keptTurnOf(chatId) !== null;
}

function writeKeptTurn(chatId: string, turn: KeptTurn | null): void {
  keptTurns.set(chatId, turn);
  if (turn) safeSession.set(KEPT_KEY + chatId, JSON.stringify(turn));
  else safeSession.remove(KEPT_KEY + chatId);
  notifyListeners(chatId);
}

/** web#301: the kept turn started at `since` has ended while this tab was connected (an error, a close or an answered Stop): its
 *  saved reply is waited for only briefly, since the server may have kept nothing. `done` also sets `finished`. A newer kept turn
 *  in the same chat is left alone. */
function markKeptEnded(chatId: string, since: number, done = false, save?: StoppedSave): void {
  const kept = keptTurnOf(chatId);
  if (!kept || kept.since !== since) return;
  const unsaved = save === 'failed' || save === 'pending';
  if (!kept.ended || (done && !kept.finished) || (unsaved && !kept.unsaved)) writeKeptTurn(chatId, { ...kept, ended: true, endedAt: kept.endedAt ?? Date.now(), ...(done ? { finished: true } : {}), ...(unsaved ? { unsaved: true } : {}) });
}

/** web#301: a Stop the server answered for the chat's kept turn, sent with no stream in this tab (after a reload): the turn has
 *  ended, so its saved reply is waited for only briefly. `since` is the kept turn the Stop was sent for, `save` what the server
 *  said became of its reply. */
export function markKeptTurnEnded(chatId: string, since: number, save?: StoppedSave): void {
  markKeptEnded(chatId, since, false, save);
}

/** web#364: the server is running a turn of this chat that this page did not send: wait for its saved reply. */
export function watchTurnElsewhere(chatId: string, message: string): void {
  if (!keptTurnOf(chatId)) writeKeptTurn(chatId, { message, partial: '', finished: false, ended: false, since: Date.now(), elsewhere: true });
}

/** The server's saved copy of the chat now holds the kept turn's reply (or waiting for it was given up). */
export function clearKeptTurn(chatId: string): void {
  if (keptTurnOf(chatId)) writeKeptTurn(chatId, null);
}

/** noevia-rs#1034: the wait stays stored for the next load of this tab and ends for this page. */
function forgetKeptTurn(chatId: string): void {
  keptTurns.set(chatId, null);
  notifyListeners(chatId);
}

/** noevia-rs#1034: the wait written at Send for turn `turn` ends once this page knows how that turn went. */
function dropUnanswered(chatId: string, turn: string): void {
  const kept = keptTurnOf(chatId);
  if (kept?.unanswered && kept.turn === turn) writeKeptTurn(chatId, null);
}

function clearAllKeptTurns(): void {
  const ids = new Set(keptTurns.keys());
  for (const key of safeSession.keys()) {
    if (key.startsWith(KEPT_KEY)) { ids.add(key.slice(KEPT_KEY.length)); safeSession.remove(key); }
  }
  keptTurns.clear();
  for (const id of ids) notifyListeners(id);
}

// A reload or tab close aborts every in-flight request; that is not a network failure and must not be written into the chat as one.
let pageUnloading = false;
const attachedWindows = typeof WeakSet !== 'undefined' ? new WeakSet<Window>() : null;

function handlePageHide(): void {
  pageUnloading = true;
  for (const entry of entries.values()) {
    // web#301: a kept turn goes on without this page; the reply so far is remembered for the reloaded page to show meanwhile.
    const kept = entry.run?.kept ? keptTurnOf(entry.chatId) : null;
    const reply = entry.streamingReplyId ? entry.messages.find((m) => m.id === entry.streamingReplyId) : undefined;
    if (kept && reply) writeKeptTurn(entry.chatId, { ...kept, partial: reply.content });
    entry.controller?.abort();
  }
}

function handlePageShow(): void {
  pageUnloading = false;
}

export function ensurePageHideListener(): void {
  if (typeof window === 'undefined') return;
  if (attachedWindows) {
    if (attachedWindows.has(window)) return;
    attachedWindows.add(window);
    pageUnloading = false;
  }
  window.addEventListener('pagehide', handlePageHide);
  window.addEventListener('pageshow', handlePageShow);
}
ensurePageHideListener();

function notifyListeners(chatId: string): void {
  const subs = listeners.get(chatId);
  if (!subs) return;
  for (const fn of subs) fn();
}

function emitEntry(entry: ChatStreamEntry): void {
  if (entries.get(entry.chatId) !== entry) return;
  snapshots.set(entry.chatId, {
    messages: entry.messages,
    streaming: entry.streaming,
    saveError: entry.saveError,
  });
  notifyListeners(entry.chatId);
}

function maybeDropEntry(chatId: string, expected?: ChatStreamEntry): void {
  const entry = entries.get(chatId);
  if (!entry || (expected && entry !== expected)) return;
  if (entry.streaming || entry.run?.readingStream || entry.pendingSaves > 0 || entry.saveError !== null) return;
  if ((viewers.get(chatId) ?? 0) > 0) return;
  entries.delete(chatId);
  snapshots.delete(chatId);
  notifyListeners(chatId);
}

export function subscribeChatStream(chatId: string, listener: () => void): () => void {
  let set = listeners.get(chatId);
  if (!set) { set = new Set(); listeners.set(chatId, set); }
  set.add(listener);
  return () => {
    const cur = listeners.get(chatId);
    if (!cur) return;
    cur.delete(listener);
    if (cur.size === 0) listeners.delete(chatId);
  };
}

export function getChatStreamSnapshot(chatId: string): ChatStreamSnapshot | null {
  return snapshots.get(chatId) ?? null;
}

/** #311: the server will not save more of this chat; it takes no more messages. */
export function isChatTooLong(chatId: string): boolean {
  return tooLong.has(chatId);
}

function markTooLong(chatId: string): void {
  if (tooLong.has(chatId)) return;
  tooLong.add(chatId);
  notifyListeners(chatId);
}

export function hasChatStream(chatId: string): boolean {
  return entries.has(chatId);
}

export function isChatStreaming(chatId: string): boolean {
  return (entries.get(chatId)?.streaming ?? false) || isKeptTurnPending(chatId);
}

export function getChatStreamMessages(chatId: string): Message[] | null {
  return entries.get(chatId)?.messages ?? null;
}

export function retainChatViewer(chatId: string): void {
  viewers.set(chatId, (viewers.get(chatId) ?? 0) + 1);
}

export function releaseChatViewer(chatId: string): void {
  const next = (viewers.get(chatId) ?? 0) - 1;
  if (next > 0) viewers.set(chatId, next);
  else viewers.delete(chatId);
  maybeDropEntry(chatId);
}

function patchEntryReply(entry: ChatStreamEntry, id: string, patch: Partial<Message> | ((m: Message) => Message)): void {
  if (entries.get(entry.chatId) !== entry) return;
  entry.messages = entry.messages.map((m) => (m.id === id ? (typeof patch === 'function' ? patch(m) : { ...m, ...patch }) : m));
  emitEntry(entry);
}

export function patchChatStreamReply(chatId: string, id: string, patch: Partial<Message> | ((m: Message) => Message)): void {
  const entry = entries.get(chatId);
  if (!entry) return;
  patchEntryReply(entry, id, patch);
}

export function replaceChatStreamMessages(chatId: string, messages: Message[]): void {
  const entry = entries.get(chatId);
  if (!entry) return;
  entry.messages = messages;
  emitEntry(entry);
}

/** web#301: the saved copy's revision, when the chat on screen already shows what it holds (a kept reply that finished here). */
export function setChatStreamRevision(chatId: string, revision: string | null): void {
  const entry = entries.get(chatId);
  if (entry) entry.revision = revision;
}

export function adoptChatStream(chatId: string, messages: Message[], revision: string | null): void {
  const entry = entries.get(chatId);
  if (!entry) return;
  entry.revision = revision;
  entry.messages = messages;
  emitEntry(entry);
}

/** Shared history save loop with 3-attempt revision-conflict merge. A chat the server called too long (413) is marked
 *  so and is not saved again: every later save would send the same transcript and be refused the same way.
 *  #4581: when the server's copy seems to begin later than ours, the server is asked, once, whether the chat has an archive.
 *  Only then is ours merged from that place on; otherwise the merge keeps all of both. `overtaken` says that a newer save of
 *  the chat is queued behind this one: after the question this one then gives way, because the newer one was listed without
 *  the other device's turns and would write over them. It still has the old revision, so it meets the conflict itself.
 *  A caller that cannot tell leaves `overtaken` out, and the server is not asked. */
export async function runTranscriptSave(opts: {
  chatId: string;
  messages: Message[];
  getRevision: () => string | null;
  setRevision: (rev: string | null) => void;
  onMerged: (msgs: Message[]) => void;
  onError: (err: string | null) => void;
  isCancelled?: () => boolean;
  overtaken?: () => boolean;
}): Promise<void> {
  let next = entriesFor(opts.messages);
  let archived: boolean | undefined;
  for (let attempt = 0; attempt < 3; attempt++) {
    if (opts.isCancelled?.() || tooLong.has(opts.chatId)) return;
    const result = await saveChatHistory(opts.chatId, next, opts.getRevision());
    if (opts.isCancelled?.()) return;
    if (result.ok) { rememberServerCopy(opts.chatId, next); opts.setRevision(result.revision); opts.onError(null); return; }
    if ('tooLong' in result) { opts.onError(null); markTooLong(opts.chatId); return; }
    // Another device saved first: merge (nothing either side wrote is dropped) and save that.
    const theirs = result.conflict.history;
    const aligned = opts.overtaken ? fromServerStart(theirs, next) : next;
    if (aligned !== next) {
      archived ??= await fetchChatHistoryRevision(opts.chatId).then((saved) => saved.archived > 0, () => false);
      if (opts.isCancelled?.() || opts.overtaken?.()) return;
    }
    opts.setRevision(result.conflict.revision);
    const merged = mergeTranscripts(theirs, archived ? aligned : next);
    if (merged !== next) {
      next = merged;
      opts.onMerged(withStoredAnswers(merged.map((h) => messageFromEntry(h, uid())), uid));
    }
  }
  // Three conflicts in a row: nothing was saved. Throwing reaches the save error line below.
  throw new Error('conflict');
}

/** #4581: whether a merged copy brought the reply to `asked`. An older answer of a regenerated turn is not that reply. */
function repliedIn(merged: Message[], asked: Message): boolean {
  const index = merged.map((m) => sameSent(m, asked)).lastIndexOf(true);
  const next = index < 0 ? undefined : merged[index + 1];
  return !!next && !asked.answers?.some((a) => a.content === next.content);
}

function persistEntry(entry: ChatStreamEntry, msgs: Message[]): void {
  if (entries.get(entry.chatId) !== entry) return;
  // The reply on screen that this save leaves out, if any.
  const replyId = entry.messages[msgs.length]?.id;
  entry.pendingSaves += 1;
  entry.saveQueue = entry.saveQueue
    .then(() => {
      if (entries.get(entry.chatId) !== entry) return;
      return runTranscriptSave({
        chatId: entry.chatId,
        messages: msgs,
        getRevision: () => entry.revision,
        setRevision: (rev) => { entry.revision = rev; },
        onMerged: (merged) => {
          if (entries.get(entry.chatId) !== entry) return;
          const live = entry.streaming ? entry.streamingReplyId : null;
          const reply = entry.messages.find((m) => m.id === (live ?? replyId));
          // #4581: a reply that ended since this save was queued stays too, unless the server's copy brought it.
          entry.messages = reply && (live || !repliedIn(merged, msgs[msgs.length - 1])) ? [...merged, reply] : merged;
          emitEntry(entry);
        },
        onError: (err) => {
          if (entries.get(entry.chatId) !== entry) return;
          if (entry.saveError !== err) { entry.saveError = err; emitEntry(entry); }
        },
        isCancelled: () => entries.get(entry.chatId) !== entry,
        overtaken: () => entry.pendingSaves > 1,
      });
    })
    .catch(() => {
      if (entries.get(entry.chatId) !== entry) return;
      entry.saveError = t('chat.saveFailed');
      emitEntry(entry);
    })
    .finally(() => {
      entry.pendingSaves -= 1;
      if (entry.pendingSaves === 0) emitEntry(entry); // the page may now say what is saved (data/server-copy.ts)
      maybeDropEntry(entry.chatId, entry);
    });
}

export function persistChatStream(chatId: string, msgs: Message[]): void {
  const entry = entries.get(chatId);
  if (!entry) return;
  persistEntry(entry, msgs);
}

// web#369: how many turns this page has started in each chat. A steer that stopped one turn must not send once another has begun.
const turnCounts = new Map<string, number>();
const turnCountOf = (chatId: string): number => turnCounts.get(chatId) ?? 0;

function acquireEntry(
  chatId: string,
  initialMessages: Message[],
  controller: AbortController | null,
  runToken: symbol,
  run: Run | null,
  streamingReplyId: string | null,
  initialRevision: string | null,
  initialSaveQueue: Promise<void>,
): ChatStreamEntry {
  turnCounts.set(chatId, turnCountOf(chatId) + 1);
  const existing = entries.get(chatId);
  if (existing) {
    existing.controller = controller;
    existing.runToken = runToken;
    existing.run = run;
    existing.messages = initialMessages;
    existing.streaming = true;
    existing.streamingReplyId = streamingReplyId;
    existing.saveError = null;
    return existing;
  }
  const entry: ChatStreamEntry = {
    chatId,
    controller,
    runToken,
    run,
    messages: initialMessages,
    streaming: true,
    streamingReplyId,
    revision: initialRevision,
    saveQueue: initialSaveQueue,
    pendingSaves: 0,
    saveError: null,
  };
  entries.set(chatId, entry);
  return entry;
}

export async function startChatStream(opts: {
  chatId: string;
  home: string | null;
  getChat: () => ChatRow | null;
  modelChoice: ChatModelChoice | null;
  text: string;
  base?: Message[];
  turn?: Turn;
  fallbackMessages: Message[];
  initialRevision: string | null;
  initialSaveQueue: Promise<void>;
  getLatestInitialRevision?: () => string | null;
  upsertChat: UpsertChatFn;
  patchChat: PatchChatFn;
}): Promise<StreamOutcome> {
  ensurePageHideListener();
  const { chatId, home, text, turn = {} } = opts;
  // A stream in flight (its entry registered below, before any await) blocks a second send; the render-time `streaming` is stale here.
  // #311: a chat the server will not save more of takes no more messages.
  if (isChatStreaming(chatId) || tooLong.has(chatId)) return { started: false };
  const existingEntry = entries.get(chatId);
  const prior = existingEntry?.messages ?? opts.fallbackMessages;
  const before = opts.base ?? prior;
  const variantFields = turn.variantOf?.kind === 'answer' ? answersBeforeRegenerate(turn.variantOf.user, turn.variantOf.reply)
    : turn.variantOf?.kind === 'branch' ? branchesBeforeEdit(turn.variantOf.user, turn.variantOf.tail) : {};
  const sentImages = turnImageIdsToSend(turn.turnImageIds);
  // The attachments stay on the message in this session, so Retry, Regenerate and Edit send them again.
  const sentPin = storablePin(turn.skill);
  const userMsg: Message = { id: uid(), role: 'user', content: text, at: Date.now(), ...(sentPin ? { skill: sentPin } : {}), ...(sentImages.length ? { turnImageIds: sentImages } : {}), ...(turn.files?.length ? { files: turn.files } : {}), ...(turn.uiAnswer ? { uiAnswer: turn.uiAnswer, uiAnswerPending: true } : {}), ...variantFields };
  const history = modelHistory(before);
  const replyId = uid();
  const controller = new AbortController();
  const runToken = Symbol('chat-stream');
  const run: Run = { kept: false, stopping: null, keptSince: null, turnId: uid(), sent: false, answered: false, readingStream: false };
  const initialMessages: Message[] = [...before, userMsg, { id: replyId, role: 'assistant', content: '', at: Date.now(), reasoning: '', toolCalls: [], ...(turn.notice ? { warning: turn.notice } : {}) }];
  const entry = acquireEntry(chatId, initialMessages, controller, runToken, run, replyId, opts.initialRevision, opts.initialSaveQueue);
  if (!existingEntry && opts.getLatestInitialRevision) {
    const getRev = opts.getLatestInitialRevision;
    entry.saveQueue = entry.saveQueue.then(() => {
      if (entries.get(chatId) !== entry) return;
      const r = getRev();
      if (r !== null) entry.revision = r;
    });
  }
  markChatStreaming(chatId, true);
  emitEntry(entry);
  // A card answer is saved once the server has taken it (its first event): the server checks the answer against the saved chat (B6),
  // and a refused answer must leave no turn behind.
  let accepted = !turn.uiAnswer;
  if (accepted) persistEntry(entry, [...before, userMsg]);
  // noevia-rs#1034: the server keeps a turn whose page goes before any answer, so the reloaded page is told at once to wait
  // for it. Not a card answer: its message is not saved until the server takes it.
  if (accepted) writeKeptTurn(chatId, { message: text, partial: '', finished: false, ended: false, since: Date.now(), turn: run.turnId, unanswered: true });
  let refused: StreamOutcome['refused'];
  const isCurrentRun = (): boolean => entries.get(chatId) === entry && entry.runToken === runToken;
  const sentAt = Date.now();
  // #223: the chat's own model choice, read now so a pick made while an earlier turn streams applies from this turn.
  const modelPick = opts.modelChoice;
  const startedAt = Date.now();
  let acc = '';
  let reasoning = '';
  let settled = false;
  const tools: ToolCallView[] = [];
  const settle = () => {
    if (settled || !isCurrentRun()) return;
    settled = true;
    entry.streaming = false;
    if (entry.controller === controller) entry.controller = null;
    if (entry.streamingReplyId === replyId) entry.streamingReplyId = null;
    markChatStreaming(chatId, false);
    // noevia-rs#1034: the page going before any answer leaves the stored wait for the reloaded page (a page restored from the
    // back/forward cache forgets it and shows the cut-off reply). A request that had gone out is the server's to finish and
    // save, so no copy is saved over it from here.
    const leftUnanswered = pageUnloading && !run.answered && !turn.uiAnswer;
    if (leftUnanswered) forgetKeptTurn(chatId);
    else dropUnanswered(chatId, run.turnId);
    entry.messages = entry.messages.map((m) => (m.id === replyId ? settleReply({ ...m, processingStatus: undefined, queue: undefined }) : m.id === userMsg.id && m.uiAnswerPending ? { ...m, uiAnswerPending: undefined } : m));
    emitEntry(entry);
    // web#301: a kept turn's reply is the server's to save, finished or not; this tab saving its own copy could land
    // first and keep the server's from being appended (rs#951). The chat reads the saved copy back (use-chat).
    if (!run.kept && !(leftUnanswered && run.sent)) persistEntry(entry, entry.messages);
    else maybeDropEntry(chatId, entry);
  };
  try {
    await opts.upsertChat(home, chatId, (meta) => meta
      ? (() => {
        const nextTitle = titleAfterSend(meta.title, prior, opts.base, text, getGeneratedTitle(chatId), home !== null);
        if (nextTitle !== meta.title) clearGeneratedTitle(chatId);
        return { ...meta, ...(modelPick ? metaFields(modelPick, meta) : {}), title: nextTitle, preview: text.slice(0, 200), updatedAt: sentAt };
      })()
      : { id: chatId, title: deriveChatTitle(text), preview: text.slice(0, 200), updatedAt: sentAt, createdAt: sentAt, ...(modelPick ? metaFields(modelPick, undefined) : {}) }).catch(() => undefined);
    if (!isCurrentRun()) return { started: true };
    if (controller.signal.aborted) throw Object.assign(new Error('aborted'), { name: 'AbortError' });

    // L38 PR 7b: no tool list rides on the turn. The server decides which tools to offer (web search for each message, the saved tools preferences),
    // and the chat only says when the person pinned web search on or off for it (`webMode`; 'auto' otherwise).
    run.sent = true;
    run.readingStream = true;
    for await (const ev of streamChat({ spaceId: home || 'free', message: text, history, projectId: home, chatId, mode: 'chat', turnImageIds: sentImages, ...webModeRequest(chatId), ...clientTimeFields(userMsg.at),
      ...loopDepthRequest(loopDepthForTurn(chatId)),
      ...(turn.skill ? { skill: turn.skill } : {}),
      ...requestFields(modelPick),
      ...(turn.resend ? { resend: turn.resend } : {}),
      ...(turn.uiAnswer ? { uiAnswer: turn.uiAnswer } : {}) }, controller.signal, run.turnId)) {
      if (!isCurrentRun()) {
        // A kept turn's Stop goes out before its connection closes: leaving the stream closes it. `return`, not `break`: this is
        // not the stream closing on its own, so the after-loop end mark must not run (only an answered Stop ends the turn).
        if (run.stopping) await run.stopping;
        return { started: true };
      }
      if (!run.answered) {
        run.answered = true;
        if (ev.type !== 'detach') dropUnanswered(chatId, run.turnId);
      }
      if (!accepted) {
        accepted = true;
        entry.messages = entry.messages.map((m) => (m.id === userMsg.id ? { ...m, uiAnswerPending: undefined } : m));
        emitEntry(entry);
        persistEntry(entry, entry.messages.filter((m) => m.id !== replyId));
      }
      if (ev.type === 'detach') {
        run.kept = ev.kept === true;
        if (run.kept) { run.keptSince = Date.now(); writeKeptTurn(chatId, { message: text, partial: '', finished: false, ended: false, since: run.keptSince, turn: run.turnId }); }
        else clearKeptTurn(chatId);
        continue;
      }
      if (settled && ev.type !== 'title') continue;
      // #778: where this reply was served (this device or the cloud) and why. Its own check, since the same event also names the model.
      if (ev.type === 'meta' && isRouteTarget(ev.routing)) {
        patchEntryReply(entry, replyId, { routeTarget: { route: ev.routing.route, reason: ev.routing.reason, ...(typeof ev.routing.detail === 'string' ? { detail: ev.routing.detail } : {}) }, routePending: undefined });
      }
      // Plan 2026-12-03 §2.3: the reply's own `answeredBy` may also ride on its meta event.
      if (ev.type === 'meta' && ev.brain === 'off') patchEntryReply(entry, replyId, { warning: t('chat.cloud.brainOff') });
      if (ev.type === 'meta' && ev.answeredBy !== undefined) { const by = parseAnsweredBy(ev.answeredBy); if (by) patchEntryReply(entry, replyId, { answeredBy: by }); }
      if (ev.type === 'status' && ev.text) patchEntryReply(entry, replyId, { processingStatus: ev.text, processingStatusId: typeof ev.id === 'string' ? ev.id : undefined, processingStatusDetail: statusDetail(ev.detail), ...(endsQueue(ev.id) ? { queue: undefined } : {}) });
      else if (ev.type === 'queue') { const queue = parseQueueEvent(ev); if (queue || isPrefill(ev)) patchEntryReply(entry, replyId, { queue: queue ?? undefined }); }
      else if (ev.type === 'meta' && ev.model) {
        // #3505: roles whose saved model is gone answered with another model; read defensively (an older server sends none).
        const fallbacks = fallbacksFromMeta(ev);
        patchEntryReply(entry, replyId, { senderLabel: ev.route ? `Auto (${ev.route}) · ${ev.model}` : ev.model, routingDecision: ev.routingDecision, ...(fallbacks.length ? { routeFallbacks: fallbacks } : {}) });
      }
      else if (ev.type === 'route_pending' && typeof ev.id === 'string') patchEntryReply(entry, replyId, { routePending: { id: ev.id, flag: (typeof ev.flag === 'string' ? ev.flag : 'unavailable') as NonNullable<Message['routePending']>['flag'] } });
      else if (ev.type === 'warning' && ev.text) patchEntryReply(entry, replyId, { warning: ev.text });
      else if (ev.type === 'reasoning' && ev.text) { reasoning += ev.text; patchEntryReply(entry, replyId, { reasoning, processingStatus: undefined, queue: undefined }); }
      else if (ev.type === 'preamble' && ev.text) {
        const at = acc.lastIndexOf(ev.text);
        if (at >= 0) acc = acc.slice(0, at) + acc.slice(at + ev.text.length);
        reasoning += (reasoning ? '\n\n' : '') + ev.text.trim();
        patchEntryReply(entry, replyId, { content: acc.trimStart(), reasoning });
      } else if (ev.type === 'delta' && ev.text) { acc += ev.text; patchEntryReply(entry, replyId, { content: acc, processingStatus: undefined, queue: undefined }); }
      else if (ev.type === 'tool') {
        const at = typeof ev.index === 'number' ? ev.index : tools.length;
        tools[at] = { name: ev.name || 'tool', args: ev.args || '', status: 'running' };
        patchEntryReply(entry, replyId, { toolCalls: tools.filter(Boolean).map((c) => ({ ...c })) });
      } else if (ev.type === 'tool_pending') {
        notifyIfAway(t('chat.notify.approvalTitle'), t('chat.notify.approvalBody'), `approval-${chatId}`, 'approvalNeeded');
        const at = typeof ev.index === 'number' ? ev.index : Math.max(0, tools.length - 1);
        tools[at] = pendingToolCall(ev);
        patchEntryReply(entry, replyId, { toolCalls: tools.filter(Boolean).map((c) => ({ ...c })) });
      } else if (ev.type === 'tool_result' && ev.name) {
        const done = resultSlot(tools, typeof ev.index === 'number' ? ev.index : undefined, ev.name);
        const chip = finishedToolCall(done >= 0 ? tools[done] : undefined, { name: ev.name, text: ev.text, applied: ev.applied === true, target: ev.target, declined: ev.declined === true, notRun: ev.notRun === true, reason: typeof ev.reason === 'string' ? ev.reason : undefined, public: ev.public === true }, TOOL_RESULT_LIMIT);
        if (done >= 0) tools[done] = chip; else tools.push(chip);
        patchEntryReply(entry, replyId, { toolCalls: tools.filter(Boolean).map((c) => ({ ...c })) });
      } else if (ev.type === 'context') {
        // The server's measure of how full the chat's memory is, kept on this reply for the context meter (never saved).
        const meter = contextMeterFromEvent(ev);
        if (meter) patchEntryReply(entry, replyId, (m) => ({ ...m, contextMeter: { meter, replyBytes: utf8Bytes(m.content) } }));
      } else if (ev.type === 'route_remembered') {
        // The chat's routing flags the server just saved (#778): kept on this chat, so the next message sees them.
        const patch: Partial<ChatMeta> = {};
        if (typeof ev.forceLocal === 'boolean') patch.forceLocal = ev.forceLocal;
        if (typeof ev.allowCloud === 'boolean') patch.allowCloud = ev.allowCloud;
        if (Object.keys(patch).length && isCurrentRun()) {
          const row = opts.getChat();
          if (row) void opts.patchChat(row, patch).catch(() => undefined);
          else void opts.upsertChat(home, chatId, (meta) => ({ ...(meta ?? { id: chatId, title: deriveChatTitle(text), updatedAt: sentAt }), ...patch })).catch(() => undefined);
        }
      } else if (ev.type === 'tools_scope') patchEntryReply(entry, replyId, { toolScope: ev.text || undefined, toolScopeBoxes: ev.boxes });
      else if (ev.type === 'skills_scope') patchEntryReply(entry, replyId, { skillScope: ev.text || undefined });
      else if (ev.type === 'answered_by') { const by = parseAnsweredBy(ev.answeredBy); if (by) patchEntryReply(entry, replyId, { answeredBy: by }); }
      else if (ev.type === 'overflow') { const notice = parseOverflow(ev); if (notice) patchEntryReply(entry, replyId, { overflow: notice }); }
      else if (ev.type === 'telemetry') {
        // The first word's wait arrives before the usage totals do; the speed line shows it as soon as it is known.
        const first = typeof ev.timeToFirstToken === 'number' && Number.isFinite(ev.timeToFirstToken) && ev.timeToFirstToken >= 0 ? ev.timeToFirstToken : null;
        if (first !== null) patchEntryReply(entry, replyId, (m) => ({ ...m, replyExtras: { firstTokenSeconds: first, mtpRate: m.replyExtras?.mtpRate ?? null } }));
      } else if (ev.type === 'ui') { const ui = readUi(ev); if (ui) patchEntryReply(entry, replyId, { ui, uiLive: true }); }
      else if (ev.type === 'sources' && Array.isArray(ev.sources)) patchEntryReply(entry, replyId, { sources: ev.sources });
      else if (ev.type === 'usage') {
        const extras = replyExtrasFromUsage(ev);
        if (extras) patchEntryReply(entry, replyId, { replyExtras: extras });
        patchEntryReply(entry, replyId, { stats: { promptTokens: ev.promptTokens ?? undefined, completionTokens: ev.completionTokens ?? undefined, totalTokens: ev.totalTokens ?? undefined, tokensPerSecond: ev.tokensPerSecond ?? undefined, elapsedMs: Date.now() - startedAt } });
      } else if (ev.type === 'paused') {
        const applied = typeof ev.applied === 'number' && Number.isInteger(ev.applied) && ev.applied >= 0 ? ev.applied : 0;
        const pause: ReplyPause = ev.reason === 'declined' ? { reason: 'declined', applied, declined: declinedNames(ev.declined) }
          : ev.reason === 'sensitive-tool-result' ? { reason: 'sensitive', applied } : { reason: 'supervision', applied };
        patchEntryReply(entry, replyId, { paused: pause });
      } else if (ev.type === 'title' && typeof ev.title === 'string') {
        if (!isCurrentRun()) continue;
        const first = before.find((m) => m.role === 'user')?.content ?? text;
        const generated = ev.title;
        const isProjectChat = home !== null;
        const row = opts.getChat();
        if (row) {
          const title = adoptGeneratedTitle(row.title, first, generated, isProjectChat);
          if (title) {
            rememberGeneratedTitle(chatId, title);
            void opts.patchChat(row, { title }).catch(() => undefined);
          }
        } else {
          void opts.upsertChat(home, chatId, (meta) => {
            const title = adoptGeneratedTitle(meta?.title, first, generated, isProjectChat);
            if (title) rememberGeneratedTitle(chatId, title);
            return { ...(meta ?? { id: chatId, title: deriveChatTitle(text), updatedAt: sentAt }), ...(title ? { title } : {}) };
          }).catch(() => undefined);
        }
      } else if (ev.type === 'error') {
        // #4160: when the server cuts a repetition loop, switch the live streamed reply to the
        // trimmed text so live view and saved/reloaded history match.
        if (ev.code === 'repetition_loop' && ev.repetitionSource !== 'reasoning' && typeof ev.trimmedContent === 'string') {
          acc = ev.trimmedContent;
          patchEntryReply(entry, replyId, { content: acc });
        }
        // #3627: a too-long refusal is terminal before any model call; clear the kept wait immediately
        // so Stop clears on that event instead of staying visible while polling history.
        if (ev.code === 'message_too_long') clearKeptTurn(chatId);
        // web#301 review: the server ended a kept turn and said so while this tab was still connected. It may save nothing (no
        // text yet), so the short wait applies, not the long one for a turn still running elsewhere.
        else if (run.keptSince !== null) markKeptEnded(chatId, run.keptSince);
        throw Object.assign(new Error(ev.text || t('chat.generationFailed')), typeof ev.code === 'string' ? { code: ev.code } : {});
      } else if (ev.type === 'done') {
        if (run.keptSince !== null) markKeptEnded(chatId, run.keptSince, true);
        settle();
        if (isCurrentRun() && !controller.signal.aborted) notifyIfAway(t('chat.notify.readyTitle'), t('chat.notify.readyBody'), `reply-${chatId}`, 'replyFinished');
      }
    }
    // No end mark here: streamChat throws when a stream closes without `done` or `error` (a proxy timeout looks the same as a real
    // end), so that lands in `catch` and keeps the long wait; the loop ends normally only after a `done`, which already marked it.
  } catch (err) {
    if (!settled && isCurrentRun() && !accepted && !pageUnloading && !controller.signal.aborted) {
      // A card answer the server refused (409, 400, 403) or that never reached it: the turn is taken back out, nothing was saved.
      const code = (err as { code?: unknown } | null)?.code;
      // #342: with no refusal code the connection may have dropped after the server took the answer: read the saved chat first,
      // and if the answer is in it, show that instead (a retry would only be refused as already answered). #4459: the same when a
      // retry is refused as answered: the server saved the first try, whose connection was lost, by itself.
      const saved = (uiAnswerRefusal(code) === null || code === 'uiAnswerUsed') && turn.uiAnswer ? await savedAnswerChat(chatId, turn.uiAnswer.uiId) : null;
      if (isCurrentRun()) {
        settled = true;
        entry.streaming = false;
        if (entry.controller === controller) entry.controller = null;
        if (entry.streamingReplyId === replyId) entry.streamingReplyId = null;
        markChatStreaming(chatId, false);
        if (saved) {
          entry.revision = saved.revision;
          entry.messages = saved.messages;
        } else {
          // #342: only the answer turn and its reply are taken back; anything another tab synced in meanwhile stays.
          entry.messages = entry.messages.filter((m) => m.id !== userMsg.id && m.id !== replyId);
          refused = { ...(typeof code === 'string' ? { code } : {}), message: err instanceof Error ? err.message : String(err) };
        }
        emitEntry(entry);
        maybeDropEntry(chatId, entry);
      }
    } else if (!settled && isCurrentRun()) {
      if (pageUnloading) {
        // The page is going away mid-reply: keep the partial text and mark it cut off (Continue / Retry), not a network error.
        patchEntryReply(entry, replyId, (m) => ({ ...m, interrupted: true }));
      } else if (controller.signal.aborted) {
        // Stop: keep what streamed in, marked stopped, never an error (#1784).
        // The stored sender stays the language-neutral token; the sender line words it when drawn (senderLabelText).
        patchEntryReply(entry, replyId, (m) => (m.content ? { ...m, stopped: true } : { ...m, stopped: true, senderLabel: STOPPED_SENDER }));
      } else {
        // #3505: the 409 `auto_roles_stale` (every Automatic role names a model that is gone) is worded here, in the interface language, with a way to the roles.
        const stale = staleRolesOf(err);
        patchEntryReply(entry, replyId, (m) => (stale ? failedReply(m, staleRolesSentence(stale.missing), 'auto-roles') : failedReply(m, failureCopy(err, sharedT, Boolean(m.content.trim())), isChatModelRefusal(err) && modelPick ? 'chat-model' : undefined)));
        notifyIfAway(t('chat.notify.failedTitle'), t('chat.notify.failedBody'), `reply-${chatId}`, 'replyFinished');
      }
    }
  } finally {
    run.readingStream = false;
    settle();
    maybeDropEntry(chatId, entry);
  }
  return { started: true, ...(refused ? { refused } : {}) };
}

/** #342: the saved chat, when it already holds the user turn answering card `uiId`; null when it does not or cannot be read. */
async function savedAnswerChat(chatId: string, uiId: string): Promise<{ messages: Message[]; revision: string | null } | null> {
  try {
    const { history, revision } = await fetchChatHistoryRevision(chatId);
    rememberServerCopy(chatId, history);
    if (!history.some((h) => h.role === 'user' && readUiAnswer(h.uiAnswer)?.uiId === uiId)) return null;
    return { messages: withStoredAnswers(history.map((h) => messageFromEntry(h, uid())), uid), revision };
  } catch {
    return null;
  }
}

/** A Stop's outcome: whether it was answered (or needed no asking), and what the server said became of the reply. */
interface Stopped { ok: boolean; save?: StoppedSave }

function stopChatStreamInternal(chatId: string): Promise<Stopped> {
  const entry = entries.get(chatId);
  if (!entry || !entry.streaming) {
    if (isKeptTurnPending(chatId)) {
      const kept = keptTurnOf(chatId);
      const since = kept?.since;
      return stopChatTurn(chatId, kept?.turn).then(({ save }) => {
        if (since !== undefined) markKeptEnded(chatId, since, false, save);
        return { ok: true, save };
      }, () => ({ ok: false }));
    }
    return Promise.resolve({ ok: true });
  }
  const replyId = entry.streamingReplyId;
  const replyMsg = replyId ? entry.messages.find((m) => m.id === replyId) : undefined;
  const wasRoutePending = Boolean(replyMsg?.routePending);
  const declined = replyId ? declineOnStop(replyMsg, (id) => decideToolApproval(id, 'deny')) : [];
  if (replyId && declined.length) {
    patchEntryReply(entry, replyId, (m) => ({ ...m, toolCalls: m.toolCalls?.map((c) => (c.approvalId && declined.includes(c.approvalId) ? { ...c, status: 'denied' as const } : c)) }));
  }
  const ctrl = entry.controller;
  const run = entry.run;
  entry.runToken = null;
  entry.run = null;
  entry.controller = null;
  entry.streamingReplyId = null;
  entry.streaming = false;
  markChatStreaming(chatId, false);
  if (replyId) {
    entry.messages = entry.messages.map((m) => {
      // A card answer stopped on its way counts as sent: the server may have taken it already (it refuses a second one).
      if (m.uiAnswerPending) return { ...m, uiAnswerPending: undefined };
      if (m.id !== replyId) return m;
      const stopped = m.content ? { ...m, stopped: true } : { ...m, stopped: true, senderLabel: STOPPED_SENDER };
      return settleReply({ ...stopped, processingStatus: undefined, queue: undefined });
    });
  }
  emitEntry(entry);
  if (run?.kept) {
    // web#301: aborting no longer ends a kept turn. Stop is asked for first, and the server saves the reply so far.
    // Once the server has answered the Stop, the turn has ended: the short wait applies (it may have saved nothing). A Stop that
    // failed (network, an expired CSRF token, a 5xx) has not ended it: the long wait stays, so nothing is sent over a turn still running.
    // #4044: when stopped during the sensitive-routing prompt, no model reply was started or saved on the server, so clear the kept wait immediately.
    const since = run.keptSince;
    if (wasRoutePending) clearKeptTurn(chatId);
    const settled = stopChatTurn(chatId, run.turnId)
      .then(({ save }): Stopped => { if (!wasRoutePending && since !== null) markKeptEnded(chatId, since, false, save); return { ok: true, save }; }, () => ({ ok: false }))
      .finally(() => { ctrl?.abort(); });
    run.stopping = settled.then(() => undefined);
    return settled;
  }
  if (run && (!run.answered || wasRoutePending)) {
    // noevia-rs#1034 / #4044: before any answer — or during an early `route_pending` before the server settles `detach` —
    // an aborted fetch alone does not end a named turn on the front (`chat_detach.rs`), so Stop is asked for explicitly first.
    dropUnanswered(chatId, run.turnId);
    persistEntry(entry, entry.messages);
    const settled = stopChatTurn(chatId, run.turnId)
      .then((): Stopped => ({ ok: true }), () => ({ ok: false }))
      .finally(() => { ctrl?.abort(); });
    run.stopping = settled.then(() => undefined);
    return settled;
  }
  persistEntry(entry, entry.messages);
  ctrl?.abort();
  return Promise.resolve({ ok: true });
}

/** Stop: start a deny post for each approval card the streaming reply waits on (not for one whose answer is already on its way),
 *  mark those cards declined, abort the stream, and settle the stopped reply immediately so an immediate Send/Retry cannot race with it. */
export function stopChatStream(chatId: string): void {
  void stopChatStreamInternal(chatId);
}

/** `superseded`: another turn began in this chat while the old one was being stopped, so nothing may be sent for this steer. */
export type SteerStop = 'stopped' | 'failed' | 'superseded';

/** web#369: for a kept turn whose Stop was answered: reads the saved chat and ends the wait for it, by `deadline` (use-chat.ts).
 *  `save` is what the server said became of the reply. A wait it leaves standing makes the steer fail. */
export type SettleKept = (deadline: number, save?: StoppedSave) => Promise<void>;

/** Stops any active or kept turn for `chatId` so that a steer can be sent at once. All of it is bounded: a Stop or a history
 *  read that never answers gives `failed` after `timeoutMs`, so the composer is never left locked. */
export async function stopChatStreamForSteer(chatId: string, settleKept?: SettleKept, timeoutMs = 5000): Promise<SteerStop> {
  const turn = turnCountOf(chatId);
  const superseded = () => turnCountOf(chatId) !== turn;
  const deadline = Date.now() + timeoutMs;
  let over = false;
  let timer: ReturnType<typeof setTimeout> | undefined;
  const late = new Promise<SteerStop>((resolve) => { timer = setTimeout(() => { over = true; resolve(superseded() ? 'superseded' : 'failed'); }, timeoutMs); });
  const work = async (): Promise<SteerStop> => {
    const stopped = await stopChatStreamInternal(chatId);
    if (superseded()) return 'superseded';
    // `over`: the steer was already given up, so a Stop answered this late changes nothing here.
    if (!stopped.ok || over) return 'failed';
    if (isKeptTurnPending(chatId)) await settleKept?.(deadline, stopped.save);
    if (superseded()) return 'superseded';
    return isChatStreaming(chatId) ? 'failed' : 'stopped';
  };
  try {
    return await Promise.race([work().catch((): SteerStop => 'failed'), late]);
  } finally {
    clearTimeout(timer);
  }
}

/** C27: a Task turn. Starts a code task through /api/chat (the server guards administrator, harness switch and project) and shows it as a
 *  task card in the reply. A refusal is a failed reply with Retry; it is never quietly run as a Chat turn. */
export async function startTaskTurn(opts: {
  chatId: string;
  projectId: string;
  text: string;
  repository: string;
  base?: Message[];
  fallbackMessages: Message[];
  initialRevision: string | null;
  initialSaveQueue: Promise<void>;
  getLatestInitialRevision?: () => string | null;
  upsertChat: UpsertChatFn;
}): Promise<void> {
  ensurePageHideListener();
  const { chatId, projectId, text, repository } = opts;
  if (isChatStreaming(chatId) || tooLong.has(chatId)) return;
  const existingEntry = entries.get(chatId);
  const before = opts.base ?? existingEntry?.messages ?? opts.fallbackMessages;
  const replyId = uid();
  const runToken = Symbol('task-turn');
  const initialMessages: Message[] = [...before, { id: uid(), role: 'user', content: text }, { id: replyId, role: 'assistant', content: '', senderLabel: CODE_TASK_SENDER, processingStatus: t('chat.taskStarting') }];
  const entry = acquireEntry(chatId, initialMessages, null, runToken, null, null, opts.initialRevision, opts.initialSaveQueue);
  if (!existingEntry && opts.getLatestInitialRevision) {
    const getRev = opts.getLatestInitialRevision;
    entry.saveQueue = entry.saveQueue.then(() => {
      if (entries.get(chatId) !== entry) return;
      const r = getRev();
      if (r !== null) entry.revision = r;
    });
  }
  const isCurrentRun = (): boolean => entries.get(chatId) === entry && entry.runToken === runToken;
  markChatStreaming(chatId, true);
  emitEntry(entry);
  const sentAt = Date.now();
  await opts.upsertChat(projectId, chatId, (meta) => meta
    ? { ...meta, preview: text.slice(0, 200), updatedAt: sentAt, mode: WIRE_CODE_TASK_MODE }
    : { id: chatId, title: deriveChatTitle(text), preview: text.slice(0, 200), updatedAt: sentAt, createdAt: sentAt, mode: WIRE_CODE_TASK_MODE }).catch(() => undefined);
  if (!isCurrentRun()) return;
  persistEntry(entry, entry.messages.slice(0, -1));
  let patch: Partial<Message>;
  try {
    const task = await startCodeTask({ projectId, chatId, repository, message: text });
    const repo = task.repository || repository;
    patch = { content: task.branch ? t('chat.taskStartedBranch', { repo, branch: task.branch }) : t('chat.taskStarted', { repo }), coworkTask: { projectId, taskId: task.taskId, repository: repo }, processingStatus: undefined };
  } catch (err) {
    patch = codeTaskStartFailure(startFailureText(err), repository);
  }
  if (!isCurrentRun()) return;
  entry.streaming = false;
  markChatStreaming(chatId, false);
  patchEntryReply(entry, replyId, patch);
  persistEntry(entry, entry.messages);
}

/** Cancel and remove a single chat's stream/entry (used when a chat is deleted mid-stream). */
export function cancelChatStream(chatId: string): void {
  tooLong.delete(chatId);
  // noevia-rs#1034: a deleted chat's turn that has not answered yet is stopped, not left to run.
  const waiting = keptTurnOf(chatId);
  if (waiting?.unanswered && waiting.turn) void stopChatTurn(chatId, waiting.turn).catch(() => undefined);
  clearKeptTurn(chatId);
  const entry = entries.get(chatId);
  const hadSnapshot = snapshots.has(chatId);
  if (entry) {
    entry.runToken = null;
    entry.streaming = false;
    entries.delete(chatId);
    snapshots.delete(chatId);
    markChatStreaming(chatId, false);
    entry.controller?.abort();
    notifyListeners(chatId);
    return;
  }
  if (hadSnapshot) {
    snapshots.delete(chatId);
    markChatStreaming(chatId, false);
    notifyListeners(chatId);
    return;
  }
  markChatStreaming(chatId, false);
}

/** Clear all entries and snapshots and abort all active streams (used on sign-out, 401 and account switch). */
export function clearChatStreams(): void {
  const active = [...entries.entries()];
  const toNotify = new Set<string>([...entries.keys(), ...snapshots.keys(), ...tooLong]);
  entries.clear();
  snapshots.clear();
  tooLong.clear();
  autoTitles.clear();
  safeSession.remove(AUTO_TITLES_KEY);
  clearAllKeptTurns();
  for (const [chatId, entry] of active) {
    entry.runToken = null;
    entry.streaming = false;
    entry.controller?.abort();
    markChatStreaming(chatId, false);
  }
  resetStreamingState();
  for (const chatId of toNotify) {
    notifyListeners(chatId);
  }
}
registerChatStreamClearer(clearChatStreams);

/** For tests. */
export function resetChatStreams(): void {
  clearChatStreams();
  listeners.clear();
  viewers.clear();
  pageUnloading = false;
}
