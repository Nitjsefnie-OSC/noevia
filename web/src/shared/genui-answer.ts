// Generative UI in chat (plan agents/plans/2026-12-01-web-generative-ui-in-chat.md §4.5, §5): the card a reply carries,
// the answer a user turn carries, and how the two are paired. Pure: no React, no fetch.
//
// - An assistant turn carries `ui: { v, uiId, spec, fallback }` (the server wrote `fallback`; the spec is checked again
//   before it is drawn). While the `generativeUi` switch is off the spec is not saved: the card is kept as its text.
// - The user turn that answers it carries `uiAnswer: { uiId, nodeId, event, value }` and a readable line as its text.
// - A card is answered by the user turn right after its reply. Nothing is written twice: the answered state is read
//   from that turn (withUiAnswers).

import type { HistoryEntry, Message } from './types';

export type UiAnswerEvent = 'choice' | 'choices' | 'submit' | 'yes' | 'no';
/** The answer to a card, as sent in `uiAnswer` and saved on the user turn. `value`: choices `{ selected: [optionId], other?: text }`,
 *  several choices parts (`choices`, with the first part as `nodeId`) `{ partId: { selected, other? } }` for every part,
 *  a form `{ fieldId: string | number | boolean }`, a confirm `{}` (the event says yes or no). */
export interface UiAnswer { uiId: string; nodeId: string; event: UiAnswerEvent; value: Record<string, unknown> }
/** A card on a reply. `spec` is untrusted; `untrusted` means the reply had read outside content before the card. */
export interface ReplyUi { v: number; uiId: string; spec?: unknown; fallback: string; untrusted?: true }

const ID = /^[A-Za-z0-9_.:-]{1,64}$/;
const UI_ID = /^ui_[A-Za-z0-9_-]{1,64}$/;
/** What the person picked in one choices part: option ids, and their own words when the card let them write some. */
export interface UiPick { selected: string[]; other?: string }
/** The pick an answer holds for the choices part `nodeId`, or undefined when it holds none. Reads a saved answer, so every shape is checked. */
export function pickOf(a: UiAnswer | undefined, nodeId: string): UiPick | undefined {
  if (!a || (a.event === 'choice' ? a.nodeId !== nodeId : a.event !== 'choices' || !Object.prototype.hasOwnProperty.call(a.value, nodeId))) return undefined;
  const v = (a.event === 'choice' ? a.value : a.value[nodeId]) as Record<string, unknown> | null;
  if (!v || typeof v !== 'object') return undefined;
  const selected = Array.isArray(v.selected) ? v.selected.filter((x): x is string => typeof x === 'string') : [];
  return { selected, ...(typeof v.other === 'string' ? { other: v.other } : {}) };
}
/** The longest fallback text kept (the server writes at most 4000). */
export const FALLBACK_MAX = 4000;
const EVENTS: readonly UiAnswerEvent[] = ['choice', 'choices', 'submit', 'yes', 'no'];

/** A card read from a `ui` stream event or a saved entry, or undefined when its id or text is unusable. */
export function readUi(x: unknown): ReplyUi | undefined {
  if (!x || typeof x !== 'object') return undefined;
  const o = x as Record<string, unknown>;
  if (typeof o.uiId !== 'string' || !UI_ID.test(o.uiId)) return undefined;
  const v = typeof o.v === 'number' && Number.isInteger(o.v) ? o.v : 0;
  const fallback = typeof o.fallback === 'string' ? o.fallback.slice(0, FALLBACK_MAX) : '';
  return { v, uiId: o.uiId, ...(o.spec !== undefined ? { spec: o.spec } : {}), fallback, ...(o.untrusted === true ? { untrusted: true as const } : {}) };
}

/** An answer read from a saved user entry, or undefined when it is malformed. */
export function readUiAnswer(x: unknown): UiAnswer | undefined {
  if (!x || typeof x !== 'object') return undefined;
  const o = x as Record<string, unknown>;
  if (typeof o.uiId !== 'string' || !UI_ID.test(o.uiId) || typeof o.nodeId !== 'string' || !ID.test(o.nodeId)) return undefined;
  if (!EVENTS.includes(o.event as UiAnswerEvent) || !o.value || typeof o.value !== 'object' || Array.isArray(o.value)) return undefined;
  return { uiId: o.uiId, nodeId: o.nodeId, event: o.event as UiAnswerEvent, value: o.value as Record<string, unknown> };
}

/** The card as it is saved. With the switch off only its text is kept (plan risk 4; the server does the same, B5). */
export function savedUi(ui: ReplyUi, switchOn: boolean): ReplyUi {
  return { v: ui.v, uiId: ui.uiId, ...(switchOn && ui.spec !== undefined ? { spec: ui.spec } : {}), fallback: ui.fallback, ...(ui.untrusted ? { untrusted: true as const } : {}) };
}

/** The `ui` and `uiAnswer` fields a saved entry puts on its message. */
export function uiFieldsOf(h: Pick<HistoryEntry, 'role' | 'ui' | 'uiAnswer'>): Pick<Message, 'ui' | 'uiAnswer'> {
  const ui = h.role === 'assistant' ? readUi(h.ui) : undefined;
  const uiAnswer = h.role === 'user' ? readUiAnswer(h.uiAnswer) : undefined;
  return { ...(ui ? { ui } : {}), ...(uiAnswer ? { uiAnswer } : {}) };
}

/** Pairs each card with the user turn right after its reply when that turn answers it (`uiAnswered`), so a reload, a merge
 *  and a live answer all draw the answered state from the one turn that holds it. Messages that do not change keep their identity. */
export function withUiAnswers(messages: Message[]): Message[] {
  let changed = false;
  const out = messages.map((m, i) => {
    if (m.role !== 'assistant' || !m.ui) return m;
    const next = messages[i + 1];
    const answer = next?.role === 'user' && next.uiAnswer?.uiId === m.ui.uiId ? next.uiAnswer : undefined;
    const pending = !!answer && next?.uiAnswerPending === true;
    if (m.uiAnswered === answer && !!m.uiAnswerPending === pending) return m;
    changed = true;
    return { ...m, uiAnswered: answer, uiAnswerPending: pending || undefined };
  });
  return changed ? out : messages;
}

/** Whether the card on the reply at `index` can still be answered: its reply is the last turn of the chat (so no user turn
 *  follows it), it is not answered, and the server has not closed it. The server checks the same rule (B6). */
export function uiAnswerable(messages: readonly Message[], index: number): boolean {
  const m = messages[index];
  return !!m && m.role === 'assistant' && !!m.ui && !m.error && index === messages.length - 1 && !m.uiAnswered && !m.uiClosed;
}

/** The server's refusals of an answer (B6). `locked`: the card cannot be answered any more; `invalid`: the answer itself was refused. */
export function uiAnswerRefusal(code: unknown): 'locked' | 'invalid' | null {
  if (code === 'uiAnswerUsed' || code === 'uiAnswerStale' || code === 'uiAnswerForbidden') return 'locked';
  if (code === 'uiAnswerInvalid') return 'invalid';
  return null;
}

// The `generativeUi` switch as this page last read it (set by the chat's hook). It decides only whether a card's spec is
// saved; the server keeps the same rule on its side (B5), so a stale value here cannot store more than the server allows.
let switchOn = false;
export function setGenUiSwitch(on: boolean): void { switchOn = on; }
export function genUiSwitchOn(): boolean { return switchOn; }
