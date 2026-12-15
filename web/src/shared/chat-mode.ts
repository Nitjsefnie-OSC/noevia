// Chat / Code task session modes (#236). Pure: no React, no fetch, so the dispatch decision is
// tested on its own (tests/client/chat-mode.test.cjs).
//
// Chat   the conversational turn loop (/api/chat streaming).
// Task   a coding task on the existing code harness (ACP), started through /api/chat with the
//        server's code-task mode value (WIRE_CODE_TASK_MODE) and then followed on the task's own endpoint. The server re-checks all of
//        this (admin, harness flag, project); this helper only decides what to try and explains
//        a fallback in one line instead of failing the send.

import { WIRE_CODE_TASK_MODE } from './legacy-wire-names';

export type ChatMode = 'chat' | 'codeTask';

/** A stored value becomes a mode; anything unknown (older chats included) is Chat. Saved chat records hold the
 *  server's value for a code task (WIRE_CODE_TASK_MODE); the client's own id is read too. */
export function parseMode(value: unknown): ChatMode {
  return value === WIRE_CODE_TASK_MODE || value === 'codeTask' ? 'codeTask' : 'chat';
}

/** The value the server stores and accepts for a mode. */
export function wireMode(mode: ChatMode): 'chat' | typeof WIRE_CODE_TASK_MODE {
  return mode === 'codeTask' ? WIRE_CODE_TASK_MODE : 'chat';
}

/** #1839: a Task (codeTask) choice nobody may act on is Chat on the client, so the caption and the send agree.
 *  Held as asked until `known` (the profile and the feature flags have both answered), so an administrator is not demoted by a load. */
export function modeWithAccess(mode: ChatMode, access: { offered: boolean; known?: boolean }): ChatMode {
  return mode === 'codeTask' && access.known !== false && !access.offered ? 'chat' : mode;
}

/** The session's mode: its saved record first, then an unsent choice for this chat, then the default. */
export function sessionMode(saved: unknown, pending: ChatMode | undefined, fallback: ChatMode = 'chat'): ChatMode {
  if (saved === WIRE_CODE_TASK_MODE || saved === 'codeTask' || saved === 'chat') return parseMode(saved);
  return pending ?? fallback;
}

/**
 * Switching mode in place is only safe before the first message: after that, the other harness
 * would run on context it never saw, so the switch becomes an explicit new session.
 */
export function switchNeedsNewSession(messageCount: number, current: ChatMode, next: ChatMode): boolean {
  return current !== next && messageCount > 0;
}

export interface DispatchInput {
  mode: ChatMode;
  /** features.codeHarness on this server. */
  harnessEnabled: boolean;
  /** The server answered this account's code state for the project (admins only). */
  canUseCode: boolean;
  projectId: string | null;
  repository: string | null;
}
export interface DispatchDecision {
  harness: ChatMode;
  /** One line shown with the reply when a Task fell back to Chat; null otherwise. */
  notice: string | null;
  /** Why a Task fell back to Chat, as a code the interface can translate; null when it did not. */
  reason: FallbackReason | null;
}
export type FallbackReason = 'harnessOff' | 'freeChat' | 'adminOnly' | 'noRepository';
const REASON_TEXT: Record<FallbackReason, string> = {
  harnessOff: 'the coding harness is off on this server',
  freeChat: 'Task runs inside a project, and this is a free chat',
  adminOnly: 'the coding harness is limited to administrators',
  noRepository: 'no repository is selected',
};

export function decideDispatch({ mode, harnessEnabled, canUseCode, projectId, repository }: DispatchInput): DispatchDecision {
  if (mode !== 'codeTask') return { harness: 'chat', notice: null, reason: null };
  const reason: FallbackReason | null = !harnessEnabled ? 'harnessOff'
    : !projectId ? 'freeChat'
    : !canUseCode ? 'adminOnly'
    : !repository ? 'noRepository'
    : null;
  return reason ? { harness: 'chat', notice: `Sent as Chat: ${REASON_TEXT[reason]}.`, reason } : { harness: 'codeTask', notice: null, reason: null };
}

/** Terminal task states: polling stops and the card shows its final state. */
export const TASK_FINAL = new Set(['completed', 'failed', 'cancelled', 'interrupted']);
