import { useCallback, useEffect, useRef, useState } from 'react';
import { decideToolApproval, fetchChatHistoryRevision } from '../../shared/api';
import { fetchOpenApprovals, nextElsewhere, OPEN_APPROVALS_POLL_MS, restoredCards } from '../../shared/open-approvals';
import { entriesFor } from '../../shared/transcript-variants';
import { bareBlankReply, savedCopyExtends, savedCopyFillsReply } from '../../shared/transcript-merge';
import { plainError } from '../lib/errors';
import type { HistoryEntry, Message, ToolCallView } from '../../shared/types';
import { t } from '../i18n';
import '../i18n/chat';

// C7: a question the assistant asked ("may I change this file?") must never become invisible. The server keeps it
// while a turn waits; this asks for it again after a reload or when it was raised in another tab or on another
// device, the same GET /api/tool-approvals?chat= read classic uses (src/open-approvals.ts). A failed read says nothing:
// the chat stays usable and the next ask tries again.

export interface OpenApprovalsState {
  /** An approval is waiting for this chat somewhere (another tab, window or device, or before a reload). */
  waiting: boolean;
  /** The questions the server kept the content of, shown here so they can be answered. Empty means "waiting, cannot show it here". */
  cards: ToolCallView[];
  /** The plain-words reason the last answer did not go through; null when nothing failed. */
  error: string | null;
  answer: (approvalId: string, decision: 'approve' | 'deny' | 'approve_all') => Promise<void>;
}

interface Options {
  chatId: string;
  /** The server has this chat (a brand-new chat has nothing to ask about). */
  existing: boolean;
  /** This tab is running the chat's reply itself: its own stream carries the card, so nothing is asked. */
  streaming: boolean;
  /** The server runs on with this chat's turn and no tab here is connected to it (after a reload, #2968): the turn may be
   *  waiting on its card, whatever the last entry shown is. */
  serverRuns: boolean;
  /** The chat's transcript is on screen (loaded). */
  loading: boolean;
  messages: () => Message[];
  /** Take the saved copy of the transcript in place of what is shown. */
  adopt: (history: HistoryEntry[], revision: string | null) => void;
}

const NONE: Pick<OpenApprovalsState, 'waiting' | 'cards'> = { waiting: false, cards: [] };

export function useOpenApprovals({ chatId, existing, streaming, serverRuns, loading, messages, adopt }: Options): OpenApprovalsState {
  const [state, setState] = useState(NONE);
  const [error, setError] = useState<string | null>(null);
  const live = useRef({ messages, adopt });
  live.current = { messages, adopt };

  useEffect(() => {
    setState(NONE);
    setError(null);
    if (!existing || streaming || loading) return;
    let alive = true, waiting = false, asking = false, shownCards = '';
    // Only a chat whose last entry is the person's own message or a blank reply can be waiting on a question; once
    // one is seen it is asked about until it is gone.
    const blankTail = () => {
      const shown = entriesFor(live.current.messages());
      const last = shown[shown.length - 1];
      return bareBlankReply(last) || last?.role === 'user';
    };
    const readSavedCopy = () => {
      void fetchChatHistoryRevision(chatId).then(({ history, revision }) => {
        if (!alive) return;
        const local = entriesFor(live.current.messages());
        if (!savedCopyExtends(local, history) && !savedCopyFillsReply(local, history)) return;
        live.current.adopt(history, revision);
      }).catch(() => undefined);
    };
    const ask = () => {
      if (!alive || asking || document.visibilityState === 'hidden') return;
      if (!waiting && !serverRuns && !blankTail()) return;
      asking = true;
      void fetchOpenApprovals(chatId).then((open) => {
        asking = false;
        if (!alive) return;
        const next = nextElsewhere(waiting, open);
        const cards = next.waiting ? restoredCards(open) : [];
        // Also other words under the same question are shown: he answers what stands there.
        const key = cards.length ? JSON.stringify(cards) : '';
        if (next.waiting !== waiting || (next.waiting && key !== shownCards)) setState(next.waiting ? { waiting: true, cards } : NONE);
        waiting = next.waiting;
        shownCards = next.waiting ? key : '';
        // Answered somewhere: the written result is read at once so it shows without a reload.
        if (next.reload) readSavedCopy();
      });
    };
    ask();
    const timer = window.setInterval(ask, OPEN_APPROVALS_POLL_MS);
    document.addEventListener('visibilitychange', ask);
    return () => { alive = false; window.clearInterval(timer); document.removeEventListener('visibilitychange', ask); };
  }, [chatId, existing, streaming, serverRuns, loading]); // serverRuns: the turn ended, so its answered card goes as its reply comes

  const answer = useCallback(async (approvalId: string, decision: 'approve' | 'deny' | 'approve_all') => {
    setError(null);
    try {
      await decideToolApproval(approvalId, decision);
      // Shown as answered at once; the next ask finds nothing open and reads the finished reply.
      setState((s) => ({ ...s, cards: s.cards.map((c) => (c.approvalId === approvalId ? { ...c, status: decision === 'deny' ? 'denied' : 'running' } : c)) }));
    } catch (e) {
      setError(plainError(e, t('chat.approval.answerFailed')));
    }
  }, []);

  return { ...state, error, answer };
}
