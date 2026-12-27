import { useCallback, useEffect, useMemo, useRef, useState, useSyncExternalStore } from 'react';
import { rememberServerCopy } from './server-copy';
import { chatTurnRunning, decideRoute, decideToolApproval, fetchChatHistoryRevision, stopChatTurn } from '../../shared/api';
import { storablePin } from '../../shared/skill-pin-store';
import type { SkillPin } from '../../shared/api-contract';
import { editBase, rerunBase } from '../../shared/applied-writes';
import { canRetry } from '../lib/reply-retry';
import { t as sharedT } from '../../shared/i18n';
import '../i18n/chat';
import { t } from '../i18n';
import { letGoOfChat } from '../../shared/new-chat-files';
import { planRegenerate, resendOutcome } from '../../shared/regenerate';
import { answerInFlight, declinedOnStop } from '../../shared/stop-approvals';
import { messageFromEntry, selectAnswer, selectBranch, withStoredAnswers } from '../../shared/transcript-variants';
import type { HistoryEntry, Message } from '../../shared/types';
import { setGenUiSwitch, uiAnswerable, uiAnswerRefusal, withUiAnswers, type UiAnswer } from '../../shared/genui-answer';
import { useFeature } from './features';
import type { ChatModelChoice } from '../lib/chat-model-choice';
import { useOpenApprovals } from './open-approvals';
import { nextEngine } from '../lib/engine-line';
import {
  adoptChatStream,
  clearKeptTurn,
  ensurePageHideListener,
  getChatStreamMessages,
  getChatStreamSnapshot,
  hasChatStream,
  isChatStreaming,
  isChatTooLong,
  isKeptTurnPending,
  markKeptTurnEnded,
  keptTurnOf,
  patchChatStreamReply,
  releaseChatViewer,
  retainChatViewer,
  takeSavedCopy,
  saveShown,
  startChatStream,
  startTaskTurn,
  stopChatStream,
  stopChatStreamForSteer,
  subscribeChatStream,
  uid,
  watchTurnElsewhere,
  type KeptTurn,
  type StreamOutcome,
  type Turn,
} from './chat-streams';
import type { ChatRow } from './workspace';
import { useWorkspace } from './workspace';

// Phase 2 chat: the legacy send path (POST /api/chat, SSE) and transcript store (GET/POST
// /api/chats/:id/history), with the legacy pure helpers for Regenerate / Edit & re-run variants,
// Retry, saved-change records and failure copy. In-flight streams and saves run in chat-streams.ts
// so navigating away or switching chats never aborts or drops a reply.

export { uid };

/** web#301: how often a chat whose kept turn is still running is read again, and how long that is waited for. */
export const KEPT_POLL_MS = 1500;
const KEPT_WAIT_MS = 15 * 60_000;
const KEPT_ENDED_WAIT_MS = 30_000;
/** web#369: how long a steer looks for the stopped reply's saved copy when the server did not say what became of it: an older one
 *  answers a Stop a moment before it saves, so one read straight away can come too early; past this, nothing was kept. */
const STEER_SAVE_WAIT_MS = 2000;
const STEER_SAVE_POLL_MS = 250;

/** web#301: the saved transcript does not hold the kept turn's reply yet: it still ends with that turn's message, or (#340) it
 *  ends before that message (the page reloaded between Send and the message's save), so the reply is still to come. */
function keptReplyMissing(history: HistoryEntry[], kept: KeptTurn): boolean {
  // web#364: a turn followed from another tab was found in the saved chat, so its message is never still to be saved: the
  // chat is waiting only while it ends with a message.
  if (kept.elsewhere) return history[history.length - 1]?.role === 'user';
  return keptMessageMissing(history, kept) || history[history.length - 1].role === 'user';
}

/** The kept turn's message is not the transcript's last user message yet (#340). */
function keptMessageMissing(entries: { role: string; content: unknown }[], kept: KeptTurn): boolean {
  for (let i = entries.length - 1; i >= 0; i--) if (entries[i].role === 'user') return entries[i].content !== kept.message;
  return true;
}

/** The saved transcript, with the kept turn's reply so far (if any) shown as still being written, after its message when that
 *  is not saved yet (#340). */
function withKeptPlaceholder(messages: Message[], kept: KeptTurn): Message[] {
  const ask: Message[] = keptMessageMissing(messages, kept) ? [{ id: uid(), role: 'user', content: kept.message }] : [];
  return [...messages, ...ask, { id: uid(), role: 'assistant', content: kept.partial, keptRunning: true, processingStatus: t('chat.keptRunning') }];
}

/** noevia#4497: the chat once the server's copy of a stopped reply was given up on: what was shown of it stays, as a stopped reply. */
function keepShownReply(messages: Message[]): Message[] {
  return messages.filter((m) => !m.keptRunning || m.content).map((m) => (m.keptRunning ? { ...m, keptRunning: undefined, processingStatus: undefined, stopped: true } : m));
}

/** The saved copy, keeping the ids of the messages already on screen in the same places, so they are not drawn anew. */
function withShownIds(shown: Message[], saved: Message[]): Message[] {
  return saved.map((m, i) => (shown[i] && shown[i].role === m.role ? { ...m, id: shown[i].id } : m));
}

/** The pin a sent message carried, in the shape `send` takes. */
const pinOf = (m: Message): { skill?: SkillPin } => { const pin = storablePin(m.skill); return pin ? { skill: pin as SkillPin } : {}; };

/** What became of a card answer: `sent` (the server took it), `locked` (the card cannot be answered any more: used, stale or not this
 *  account's), `invalid` (the server refused the answer itself) or `failed` (it did not get through). */
export type UiAnswerResult = 'sent' | 'locked' | 'invalid' | 'failed';

/** noevia#4499: how many of each chat's oldest messages the server has archived, as last read. */
const archivedCounts = new Map<string, number>();

/** `modelChoice` (#223) is the model chosen for this chat (a free chat, `perChatModel` on): every turn sends it and the chat's saved record keeps it. Null sends and saves nothing. */
export function useChat(chatId: string, chat: ChatRow | null, existing: boolean, projectId: string | null, modelChoice: ChatModelChoice | null = null) {
  const { upsertChat, patchChat, findChat } = useWorkspace();
  const home = chat?.projectId ?? projectId;
  const [messagesState, setMessagesState] = useState<Message[]>([]);
  const [loadingState, setLoading] = useState(false);
  const [saveErrorState, setSaveError] = useState<string | null>(null);
  const [historyFailedState, setHistoryFailed] = useState(false);
  const historyFailedRef = useRef(false);
  const [archived, setArchived] = useState(0);
  const ref = useRef<Message[]>([]);
  const revBox = useRef<{ chatId: string; rev: string | null }>({ chatId, rev: null });
  const saves = useRef<Promise<void>>(Promise.resolve());
  const loadedFor = useRef<string | null>(null);
  const choiceRef = useRef(modelChoice);
  choiceRef.current = modelChoice;
  // Generative UI (plan §11): the server's switch. On, cards are drawn, answered and saved with their spec; off, they are kept as text.
  const genUi = useFeature('generativeUi').on;
  useEffect(() => { setGenUiSwitch(genUi); }, [genUi]);

  const subscribe = useCallback((listener: () => void) => subscribeChatStream(chatId, listener), [chatId]);
  const getSnapshot = useCallback(() => getChatStreamSnapshot(chatId), [chatId]);
  const streamSnap = useSyncExternalStore(subscribe, getSnapshot, () => null);
  // #311: the server will not save more of this chat, so it takes no more messages.
  const tooLong = useSyncExternalStore(subscribe, useCallback(() => isChatTooLong(chatId), [chatId]), () => false);
  // web#301: the server kept this chat's last turn and its saved reply has not been read back yet. The chat counts as
  // streaming meanwhile: nothing is sent or saved over the transcript the server is about to append to.
  const keptPending = useSyncExternalStore(subscribe, useCallback(() => isKeptTurnPending(chatId), [chatId]), () => false);

  const rawMessages = streamSnap ? streamSnap.messages : messagesState;
  // Each card paired with the user turn that answers it, whether that turn was loaded, merged in or just sent.
  const messages = useMemo(() => withUiAnswers(rawMessages), [rawMessages]);
  const streamLive = streamSnap ? streamSnap.streaming : false;
  const streaming = streamLive || keptPending;
  const saveError = streamSnap ? streamSnap.saveError : saveErrorState;
  const loading = streamSnap ? false : loadingState;
  const historyFailed = streamSnap ? false : historyFailedState;

  useEffect(() => {
    ensurePageHideListener();
    retainChatViewer(chatId);
    return () => { releaseChatViewer(chatId); };
  }, [chatId]);

  const setMessages = useCallback((next: Message[] | ((prev: Message[]) => Message[])) => {
    ref.current = typeof next === 'function' ? next(ref.current) : next;
    setMessagesState(ref.current);
  }, []);

  const currentMessages = useCallback(() => getChatStreamMessages(chatId) ?? ref.current, [chatId]);

  const patchReply = useCallback((targetChatId: string, id: string, patch: Partial<Message> | ((m: Message) => Message)) => {
    if (hasChatStream(targetChatId)) {
      patchChatStreamReply(targetChatId, id, patch);
      return;
    }
    if (loadedFor.current !== targetChatId) return;
    setMessages((prev) => prev.map((m) => (m.id === id ? (typeof patch === 'function' ? patch(m) : { ...m, ...patch }) : m)));
  }, [setMessages]);

  // Load the transcript when another chat opens. A chat created by this hook's own send or with a live background stream keeps its messages.
  useEffect(() => {
    if (loadedFor.current === chatId) return;
    loadedFor.current = chatId;
    const box = { chatId, rev: null as string | null };
    revBox.current = box;
    saves.current = Promise.resolve();
    historyFailedRef.current = false;
    setHistoryFailed(false);
    setSaveError(null);
    setArchived(archivedCounts.get(chatId) ?? 0);
    if (hasChatStream(chatId)) {
      setLoading(false);
      setMessages([]);
      return;
    }
    if (!existing) { setLoading(false); setMessages([]); return; }
    let live = true;
    setLoading(true);
    setMessages([]);
    // web#364: the chat ends with a message and no reply: another tab may be having it answered right now. If the server
    // says so, the saved reply is waited for as after a reload. If not, it may have ended since the read, so read once more.
    // A server without the route says nothing, and the chat stays as loaded.
    const followElsewhere = (message: string, length: number) => {
      const stale = () => !live || hasChatStream(chatId) || keptTurnOf(chatId) !== null;
      void chatTurnRunning(chatId).then(async ({ running }) => {
        if (stale()) return;
        if (running) {
          watchTurnElsewhere(chatId, message);
          const now = keptTurnOf(chatId);
          if (now) setMessages((prev) => withKeptPlaceholder(prev, now));
          return;
        }
        const { history, revision: rev, archived: moved } = await fetchChatHistoryRevision(chatId);
        rememberServerCopy(chatId, history, rev, moved);
        if (stale() || history.length <= length) return;
        box.rev = rev;
        setMessages((prev) => withShownIds(prev, withStoredAnswers(history.map((h) => messageFromEntry(h, uid())), uid)));
      }).catch(() => undefined);
    };
    fetchChatHistoryRevision(chatId)
      .then(({ history, revision: rev, archived: moved }) => {
        archivedCounts.set(chatId, moved);
        rememberServerCopy(chatId, history, rev, moved);
        if (live) setArchived(moved);
        if (!live || hasChatStream(chatId)) return;
        box.rev = rev;
        const loaded = withStoredAnswers(history.map((h) => messageFromEntry(h, uid())), uid);
        const kept = keptTurnOf(chatId);
        const pending = !!kept && keptReplyMissing(history, kept);
        if (kept && !pending) clearKeptTurn(chatId);
        setMessages(kept && pending ? withKeptPlaceholder(loaded, kept) : loaded);
        const last = history[history.length - 1];
        if (!kept && last?.role === 'user') followElsewhere(last.content, history.length);
      })
      // The history is unknown, so nothing may be saved over it (a send would overwrite the stored chat).
      .catch(() => { if (live && !hasChatStream(chatId)) { historyFailedRef.current = true; setHistoryFailed(true); setSaveError(t('chat.loadFailed')); } })
      .finally(() => { if (live) setLoading(false); });
    return () => { live = false; };
  }, [chatId, existing, setMessages]);

  /** The kept turn's reply is in the saved chat: show that copy. A reply that finished here is already shown whole (with what only
   *  this tab knows: its speed, its sources); of the saved copy it takes what another device added.
   *  Any other is shown as the server saved it. */
  const showSavedKept = useCallback((history: HistoryEntry[], rev: string | null, kept: KeptTurn, moved: number) => {
    rememberServerCopy(chatId, history, rev, moved);
    const restored = withShownIds(currentMessages(), withStoredAnswers(history.map((h) => messageFromEntry(h, uid())), uid));
    if (hasChatStream(chatId)) { if (kept.finished) takeSavedCopy(chatId, history, rev); else adoptChatStream(chatId, restored, rev); }
    else if (loadedFor.current === chatId) { revBox.current = { chatId, rev }; setMessages(restored); }
  }, [chatId, currentMessages, setMessages]);

  const persistLocal = useCallback((id: string, msgs: Message[]) => {
    if (historyFailedRef.current) return;
    saveShown(id, msgs, revBox.current.rev);
  }, []);

  // web#301: a kept turn that ended here without its `done`, or ran on while this chat was away or the page reloaded: the
  // server saves its reply (finished, or so far and marked interrupted). Its saved copy is read until it holds that reply,
  // then shown in place of this tab's own copy, so a shorter copy from here is never what the chat keeps (rs#951).
  useEffect(() => {
    if (!keptPending || streamLive || loadingState) return;
    let alive = true;
    let timer: number | undefined;
    let lastHistory: HistoryEntry[] | null = null;
    // noevia-rs#1034: since when the server has said it does not have an unanswered turn.
    let idleSince: number | null = null;
    // The wait is timed from the turn's end when it ended here (short: the save is due at once, or there is none), otherwise
    // from its start (long: it may still be running). The history is read before the deadline is checked, so it is always read
    // at least once after the turn ended (#338 review).
    const overdue = (kept: KeptTurn) => (kept.ended
      ? Date.now() - (kept.endedAt ?? kept.since) > KEPT_ENDED_WAIT_MS
      : Date.now() - kept.since > KEPT_WAIT_MS);
    const giveUp = () => {
      // The server never saved it: stop waiting, and leave what is shown (nothing more is saved from here for that turn). A turn
      // that had not answered when the page went (noevia-rs#1034) is shown as interrupted instead, with its Retry. When even its
      // message was never saved (#340), the chat also says it did not save.
      const kept = keptTurnOf(chatId);
      if ((kept?.unsaved || kept?.finished) && !kept.elsewhere && (hasChatStream(chatId) || loadedFor.current === chatId)) {
        // noevia#4497: the server said that the stopped reply was not saved, and it never turned up: the copy here is the only one.
        // The same for a finished reply: the server adds it only while its message is the chat's last, and another device wrote on.
        if (!hasChatStream(chatId)) setMessages(keepShownReply);
        clearKeptTurn(chatId);
        persistLocal(chatId, currentMessages());
        return;
      }
      if (!hasChatStream(chatId)) {
        setMessages((prev) => (kept?.unanswered
          ? prev.map((m) => (m.keptRunning ? { ...m, keptRunning: undefined, processingStatus: undefined, interrupted: true } : m))
          : prev.filter((m) => !m.keptRunning)));
        // web#364: a turn followed from another tab was already saved there, so this tab has nothing unsaved to report.
        if (kept && !kept.elsewhere && loadedFor.current === chatId && lastHistory && keptMessageMissing(lastHistory, kept)) setSaveError(t('chat.saveFailed'));
      }
      clearKeptTurn(chatId);
    };
    const again = () => {
      const kept = keptTurnOf(chatId);
      if (!alive || !kept) return;
      if (overdue(kept)) { giveUp(); return; }
      timer = window.setTimeout(read, KEPT_POLL_MS);
    };
    const read = () => {
      if (!alive || !keptTurnOf(chatId)) return;
      void fetchChatHistoryRevision(chatId).then(({ history, revision: rev, archived: moved }) => {
        if (!alive) return;
        const now = keptTurnOf(chatId);
        if (!now) return;
        lastHistory = history;
        if (keptReplyMissing(history, now)) {
          // A turn of this page is asked about by its name, so one a restart ended is not waited for as long as a running one.
          if (!now.elsewhere && (now.ended || !now.turn)) { again(); return; }
          void chatTurnRunning(chatId, now.turn).then(({ running, engine }) => {
            if (!alive || !keptTurnOf(chatId)) return;
            // Coming back to an answer the server goes on with: its current state, at once and with each look. A server that runs it keeps it.
            setMessages((prev) => (prev.some((m) => m.keptRunning && (engine || m.engine)) ? prev.map((m) => (m.keptRunning ? { ...m, engine: running ? nextEngine(m.engine, engine, true) : undefined } : m)) : prev));
            idleSince = running ? null : idleSince ?? Date.now();
            if (idleSince !== null && Date.now() - idleSince > KEPT_ENDED_WAIT_MS) giveUp(); else again();
          }, () => { if (alive) again(); });
          return;
        }
        showSavedKept(history, rev, now, moved);
        clearKeptTurn(chatId);
      }, () => { if (alive) again(); });
    };
    read();
    return () => { alive = false; window.clearTimeout(timer); };
  }, [chatId, keptPending, streamLive, loadingState, setMessages, currentMessages, showSavedKept, persistLocal]);

  const send = useCallback(async (text: string, base?: Message[], turn: Turn = {}): Promise<StreamOutcome> => {
    // A stream in flight (its controller registered in chat-streams before any await) blocks a second send; the render-time `streaming` is stale here.
    if (isChatStreaming(chatId)) return { started: false };
    // A chat whose history failed to load is not sent to: a save would overwrite the stored transcript.
    if (historyFailedRef.current) { setSaveError(t('chat.loadFailed')); return { started: false }; }
    loadedFor.current = chatId;
    letGoOfChat(chatId);
    const box = revBox.current;
    return startChatStream({
      chatId,
      home,
      getChat: () => findChat(chatId),
      modelChoice: choiceRef.current,
      text,
      base,
      turn,
      fallbackMessages: ref.current,
      initialRevision: box.rev,
      initialSaveQueue: saves.current,
      getLatestInitialRevision: () => (box.chatId === chatId ? box.rev : null),
      upsertChat,
      patchChat,
    });
  }, [chatId, findChat, home, patchChat, upsertChat]);

  /** Stop: start a deny post for each approval card the streaming reply waits on (not for one whose answer is already on its way),
   *  mark those cards declined, then abort the stream. The posts are not waited for, and one that fails is ignored. */
  const stop = useCallback(() => {
    // web#301: a kept turn still running on the server with no stream here (after a reload or a dropped connection):
    // only the server can stop it. Its saved reply so far is then read back by the wait above.
    if (getChatStreamSnapshot(chatId)?.streaming) stopChatStream(chatId);
    else if (isKeptTurnPending(chatId)) {
      // Only an answered Stop ends the turn; a failed one leaves the long wait (the turn may still be running).
      const since = keptTurnOf(chatId)?.since;
      void stopChatTurn(chatId, keptTurnOf(chatId)?.turn).then(({ save }) => { if (since !== undefined) markKeptTurnEnded(chatId, since, save); }, () => undefined);
    }
  }, [chatId]);

  /** Steer: stop the reply. A kept turn's saved copy is then read here, not waited for: when the Stop was answered and nothing was
   *  saved, the wait ends, so that the steer is sent instead of failing. noevia#4497: a server that says what became of the reply is
   *  believed, so one read is enough; only a save still going on is looked for until the deadline, and if it does not land the wait
   *  stands and nothing is sent over it. */
  const stopForSteer = useCallback(() => stopChatStreamForSteer(chatId, async (deadline, save) => {
    const since = keptTurnOf(chatId)?.since;
    const last = deadline - 2 * STEER_SAVE_POLL_MS;
    const until = save === undefined ? Math.min(Date.now() + STEER_SAVE_WAIT_MS, last) : save === 'pending' ? last : 0;
    for (;;) {
      const { history, revision: rev, archived: moved } = await fetchChatHistoryRevision(chatId);
      const kept = keptTurnOf(chatId);
      // Another chat is open now, the steer was given up, or the wait above has already read the reply.
      if (loadedFor.current !== chatId || Date.now() >= deadline || !kept || kept.since !== since) return;
      if (save === 'saved' || !keptReplyMissing(history, kept)) showSavedKept(history, rev, kept, moved);
      else if (Date.now() < until) { await new Promise((resolve) => window.setTimeout(resolve, STEER_SAVE_POLL_MS)); continue; }
      else if (save === 'pending') return;
      // The save failed: what this page has of the reply goes with the steer. A live stream's copy is already in the chat.
      else if (!hasChatStream(chatId)) setMessages(save === 'failed' ? keepShownReply : (prev) => prev.filter((m) => !m.keptRunning));
      clearKeptTurn(chatId);
      return;
    }
  }), [chatId, setMessages, showSavedKept]);

  /** C27: a Task turn. Starts a code task through /api/chat (the server guards administrator, harness switch and project) and shows it as a
   *  task card in the reply. A refusal is a failed reply with Retry; it is never quietly run as a Chat turn. */
  const sendTask = useCallback(async (text: string, repository: string, projectId: string, base?: Message[], again?: Message) => {
    if (isChatStreaming(chatId)) return;
    if (historyFailedRef.current) { setSaveError(t('chat.loadFailed')); return; }
    loadedFor.current = chatId;
    letGoOfChat(chatId);
    const box = revBox.current;
    await startTaskTurn({
      chatId,
      projectId,
      text,
      repository,
      base,
      again,
      fallbackMessages: ref.current,
      initialRevision: box.rev,
      initialSaveQueue: saves.current,
      getLatestInitialRevision: () => (box.chatId === chatId ? box.rev : null),
      upsertChat,
    });
  }, [chatId, upsertChat]);

  /** Retry a failed, cut-off or empty last reply: re-run the same user turn. */
  const retry = useCallback((messageId: string) => {
    const msgs = currentMessages();
    const index = msgs.findIndex((m) => m.id === messageId && canRetry(m));
    if (isChatStreaming(chatId) || index !== msgs.length - 1 || index < 1 || msgs[index - 1].role !== 'user') return;
    const prompt = msgs[index - 1];
    // A task that did not start is retried as a task, never as a chat turn.
    if (msgs[index].coworkRepository && home) { void sendTask(prompt.content, msgs[index].coworkRepository!, home, rerunBase(msgs, index), prompt); return; }
    void send(prompt.content, rerunBase(msgs, index), { again: prompt, resend: resendOutcome('retry', msgs[index]), files: prompt.files, turnImageIds: prompt.turnImageIds, ...pinOf(prompt) });
  }, [chatId, currentMessages, home, send, sendTask]);

  /** "Retry as a new task" on a task card: the same message, the same repository, a new task. */
  const rerunTask = useCallback((text: string, repository: string) => { if (home) void sendTask(text, repository, home); }, [home, sendTask]);

  /** Continue a reply that was cut off (interrupted or stopped): the legacy "Continue" prompt. */
  const continueReply = useCallback(() => { if (!isChatStreaming(chatId)) void send(sharedT('chat.interrupted.continuePrompt')); }, [chatId, send]);

  /** Regenerate the last reply; the replaced answer stays as a stored variant. */
  const regenerate = useCallback((messageId: string) => {
    const msgs = currentMessages();
    const plan = planRegenerate(msgs, messageId);
    if (isChatStreaming(chatId) || !plan) return;
    void send(plan.userText, plan.base, { files: msgs[msgs.length - 2].files, turnImageIds: plan.turnImageIds, ...(plan.skill ? { skill: plan.skill as SkillPin } : {}), resend: resendOutcome('regenerate', msgs[msgs.length - 1]), variantOf: { kind: 'answer', user: msgs[msgs.length - 2], reply: msgs[msgs.length - 1] } });
  }, [chatId, currentMessages, send]);

  /** Edit a sent message and re-run from there; the old version stays as a stored branch. */
  const editAndRerun = useCallback((messageId: string, nextText: string) => {
    const msgs = currentMessages();
    const index = msgs.findIndex((m) => m.id === messageId);
    const text = nextText.trim();
    if (isChatStreaming(chatId) || index < 0 || msgs[index].role !== 'user' || !text) return;
    void send(text, editBase(msgs, index), { files: msgs[index].files, turnImageIds: msgs[index].turnImageIds, ...pinOf(msgs[index]), variantOf: { kind: 'branch', user: msgs[index], tail: msgs.slice(index + 1) } });
  }, [chatId, currentMessages, send]);

  const showVariant = useCallback((pick: (msgs: Message[]) => Message[] | null) => {
    if (isChatStreaming(chatId)) return;
    const updated = pick(currentMessages());
    if (!updated) return;
    persistLocal(chatId, updated);
  }, [chatId, currentMessages, persistLocal]);
  const chooseAnswer = useCallback((userId: string, next: number) => showVariant((msgs) => { const i = msgs.findIndex((m) => m.id === userId); return i < 0 ? null : selectAnswer(msgs, i, next); }), [showVariant]);
  const chooseVersion = useCallback((userId: string, next: number) => showVariant((msgs) => { const i = msgs.findIndex((m) => m.id === userId); return i < 0 ? null : selectBranch(msgs, i, next, uid); }), [showVariant]);

  /** Answer a write tool's approval card in place. */
  const decideTool = useCallback(async (replyId: string, approvalId: string, decision: 'approve' | 'deny' | 'approve_all') => {
    // A card Stop declined is not answered afterwards. While an answer is on its way, Stop leaves its card alone.
    if (declinedOnStop.has(approvalId) || answerInFlight.has(approvalId)) return;
    const targetChatId = chatId;
    answerInFlight.add(approvalId);
    try { await decideToolApproval(approvalId, decision); } finally { answerInFlight.delete(approvalId); }
    patchReply(targetChatId, replyId, (m) => ({ ...m, toolCalls: m.toolCalls?.map((c) => (c.approvalId === approvalId ? { ...c, status: decision === 'deny' ? 'denied' : 'running' } : c)) }));
  }, [chatId, patchReply]);

  /** Answer a card (plan §5): the answer is the next user turn, sent like any message with `uiAnswer` beside its readable line. It never
   *  touches a tool approval. Only the card on the last reply, with no turn after it, can be answered (the server checks the same). */
  const answerUi = useCallback(async (replyId: string, answer: UiAnswer, line: string): Promise<UiAnswerResult> => {
    const msgs = withUiAnswers(currentMessages());
    const index = msgs.findIndex((m) => m.id === replyId);
    if (!genUi || isChatStreaming(chatId) || !uiAnswerable(msgs, index) || msgs[index].ui?.uiId !== answer.uiId) return 'locked';
    const targetChatId = chatId;
    const out = await send(line, undefined, { uiAnswer: answer });
    if (!out.started) return 'failed';
    if (!out.refused) return 'sent';
    const refusal = uiAnswerRefusal(out.refused.code);
    if (refusal === 'locked') patchReply(targetChatId, replyId, { uiClosed: true });
    return refusal ?? 'failed';
  }, [chatId, currentMessages, genUi, patchReply, send]);

  /** Answer the "this looks sensitive" routing question. */
  const decideRouting = useCallback(async (replyId: string, id: string, decision: 'cloud' | 'local') => {
    const targetChatId = chatId;
    await decideRoute(id, decision, false);
    patchReply(targetChatId, replyId, { routePending: undefined });
  }, [chatId, patchReply]);

  // C7: a question waiting for an answer after a reload, or in another tab or on another device.
  const approvalsElsewhere = useOpenApprovals({
    chatId, existing, streaming: streamLive, serverRuns: keptPending, loading, messages: currentMessages,
    adopt: useCallback((history: HistoryEntry[], rev: string | null) => {
      const restored = withStoredAnswers(history.map((h) => messageFromEntry(h, uid())), uid);
      if (hasChatStream(chatId)) {
        adoptChatStream(chatId, restored, rev);
      } else {
        revBox.current = { chatId, rev };
        setMessages(restored);
      }
    }, [chatId, setMessages]),
  });

  return { chatId, messages, loading, streaming, saveError, historyFailed, tooLong, archived, approvalsElsewhere, genUi, send, sendTask, rerunTask, stop, stopForSteer, retry, continueReply, regenerate, editAndRerun, chooseAnswer, chooseVersion, decideTool, decideRouting, answerUi };
}
