import type { HistoryEntry, Message, ModelHistoryEntry, ToolCallView } from './types';

/** #658: the writes a reply ran successfully (the server marks their `tool_result` as applied). */
export function appliedCalls(m: Pick<Message, 'toolCalls'>): ToolCallView[] {
  return (m.toolCalls || []).filter((c) => c && c.applied === true);
}

/** A reply with no text that only says what it saved: the record kept for a replaced reply (appliedRecord),
 *  or a reply that ended after its writes. */
function isWriteRecord(m: Message): boolean {
  return !m.content.trim() && m.paused !== undefined;
}

/** What identifies a saved change across a record and a reply that shows the same one. */
function writeSignature(c: ToolCallView): string {
  return [c.name, c.target || '', c.args || '', c.result || ''].join('\u0000');
}

/** #1692: how many finished reads of a failed reply are sent with the next turn. */
export const FAILED_REPLY_READS = 5;

/** #1692: the calls of a reply that ran, are not writes (applied or declined) and returned a usable result.
 *  #1700: only tools the server marked public (search, Wikipedia; core tools-mode isPublicToolName): a private read
 *  (notes, files, Drive, the project reader) is never resent, so it cannot reach a cloud model on the next turn.
 *  #1702: a call the server did not run is not a result. */
export function finishedReads(m: Pick<Message, 'toolCalls'>): ToolCallView[] {
  return (m.toolCalls || []).filter((c) => c && c.status === 'done' && c.public === true && c.notRun !== true && c.applied !== true && typeof c.name === 'string'
    && typeof c.result === 'string' && c.result.trim() !== '' && !/^ERROR\b/.test(c.result));
}

/** The history sent with a turn. Each turn as before (a failed reply's own text is left out),
 *  plus one entry per change an earlier reply already saved, INCLUDING a reply that then failed
 *  or was paused (#658). The server words those for the model as done, so it does not propose
 *  the same change again on the next turn or on a Retry. */
export function modelHistory(messages: Message[]): ModelHistoryEntry[] {
  const out: ModelHistoryEntry[] = [];
  const sent = new Set(withoutRefusedTurns(messages));
  // #1517: a switcher can show a stored answer or version again while the record of its writes (kept when it was
  // replaced) is still in the transcript. The record then says nothing the shown reply does not: its entries are
  // dropped when the same write is told by a later reply, so the model hears each change once.
  const laterWrites = new Set<string>();
  // Keyed by message and call position: a record and the answer it came from share the same call objects.
  const skip = new Set<string>();
  for (let i = messages.length - 1; i >= 0; i--) {
    const m = messages[i];
    if (m.role !== 'assistant') continue;
    const record = isWriteRecord(m);
    appliedCalls(m).forEach((c, n) => {
      if (record && laterWrites.has(writeSignature(c))) skip.add(`${i}:${n}`);
      else if (!record) laterWrites.add(writeSignature(c));
    });
  }
  for (const [i, m] of messages.entries()) {
    if (!m.error && sent.has(m)) out.push({ role: m.role, content: m.content, ...(typeof m.at === 'number' && m.at > 0 ? { at: m.at } : {}) });
    if (m.role !== 'assistant') continue;
    // A card the reply showed: the model reads it back as its plain-text form, never the spec. The server words it under
    // its own note (B7), as it does the #1692 reads.
    if (!m.error && m.ui?.fallback) out.push({ role: 'tool', name: 'render_ui', content: m.ui.fallback });
    for (const [n, c] of appliedCalls(m).entries()) {
      if (skip.has(`${i}:${n}`)) continue;
      out.push({ role: 'tool', name: c.name, content: c.result || '', applied: true,
        ...(c.target ? { target: c.target } : {}), ...(c.args ? { args: c.args } : {}) });
    }
    // #1692: a reply that failed before its answer keeps no text, so the reads it did finish are all the next turn
    // has of it ("using what your search found..."). Their bounded results are sent; the server carries them under
    // its own note. A reply with an answer is not repeated: its text already says what the tools found.
    if (m.error || !m.content.trim()) {
      for (const c of finishedReads(m).slice(0, FAILED_REPLY_READS)) out.push({ role: 'tool', name: c.name, content: c.result || '' });
    }
    // #666: writes the user declined (or did not answer in time). The reply that asked for them
    // has no text after the decline, so the model is told they did not run. The on-screen note
    // itself is never sent.
    for (const c of m.toolCalls || []) {
      if (c && c.status === 'denied' && c.applied !== true && typeof c.name === 'string') {
        out.push({ role: 'tool', name: c.name, content: c.result || '', declined: true });
      }
    }
  }
  return out;
}

/** A reply turned into the record of the changes it saved: its tool list and a note, no text.
 *  What stays in the transcript when a reply that saved changes is failed, retried or replaced. */
export function appliedRecord(m: Message): Message | null {
  const applied = appliedCalls(m).length;
  if (m.role !== 'assistant' || !applied) return null;
  // Only the tool list and the note: none of the reply's text, routing, thinking or stats.
  // #666 review: without the calls that were not approved. A re-run is "try again": the model is
  // not told those were refused (a new write gets a fresh card anyway). A reply that ended on a
  // decline keeps saying so in its note.
  const toolCalls = (m.toolCalls || []).filter((c) => c && c.status !== 'denied');
  const paused: Message['paused'] = m.paused?.reason === 'declined'
    ? { reason: 'declined', applied, declined: declinedNames(m.paused.declined) }
    : { reason: 'stopped', applied };
  return { id: m.id, role: 'assistant', content: '', toolCalls, paused };
}

/** The transcript to resend on when the reply at `index` (produced by the user turn right
 *  before it) is re-run by Retry or Regenerate. Without saved changes: everything before that
 *  user turn, as before. With them (#658): the user turn and the reply's record stay, so the
 *  model is told the change is done instead of being asked the same thing with no trace of it. */
export function rerunBase(messages: Message[], index: number): Message[] {
  const record = index >= 1 ? appliedRecord(messages[index]) : null;
  return record ? [...messages.slice(0, index), record] : messages.slice(0, Math.max(0, index - 1));
}

/** The transcript to resend on when the user message at `index` is edited and re-run. Everything
 *  from that message on is dropped as before, EXCEPT the records of changes the dropped replies
 *  already saved (#658 review): those writes happened, so the model must still be told they are
 *  done, or it proposes them again. */
export function editBase(messages: Message[], index: number): Message[] {
  const kept = messages.slice(0, Math.max(0, index));
  const records = messages.slice(Math.max(0, index)).map(appliedRecord).filter((m): m is Message => m !== null);
  return [...kept, ...records];
}

/** Longest failure sentence that is saved (the server bounds it too). */
export const STORED_FAILURE_MAX = 1000;

/** What a reply is saved as. A failed reply (#2116) is saved as a failed turn: the sentence the person was shown,
 *  the text that had streamed in before it, and the record of any changes it saved (#658), so a reload shows the
 *  failure with Retry instead of a question nobody answered. It is never replayed to a model: it carries `error`,
 *  which modelHistory leaves out, and only the record of saved changes is told as done. */
export function persistableMessage(m: Message): Message | null {
  if (!m.error) return m;
  if (m.role !== 'assistant') return null;
  const record = appliedRecord(m);
  // A failed Task start is retried on the harness that failed (retryLast), which a saved entry cannot say; it is not saved.
  if (m.coworkRepository) return record;
  // An older error reply has no `failure`: its content is the sentence itself and nothing had streamed in.
  const failure = (m.failure ?? m.content).trim().slice(0, STORED_FAILURE_MAX);
  if (!failure) return record;
  return { id: m.id, role: 'assistant', content: m.failure !== undefined ? m.content : '', error: true, failure,
    ...(m.failureAction ? { failureAction: m.failureAction } : {}),
    ...(record ? { toolCalls: record.toolCalls, paused: record.paused } : {}) };
}

/** The failure sentence read back from a saved assistant entry (#2116): a non-empty string, bounded. Anything else
 *  reads as a reply that did not fail. */
export function storedFailure(h: Pick<HistoryEntry, 'role' | 'failure'>): string | undefined {
  if (h.role !== 'assistant' || typeof h.failure !== 'string') return undefined;
  const text = h.failure.trim().slice(0, STORED_FAILURE_MAX);
  return text || undefined;
}

/** The `paused` field read back from a saved history entry, if it is well formed. */
export function storedPause(h: Pick<HistoryEntry, 'paused'>): Message['paused'] {
  const p = h.paused;
  if (!p || (p.reason !== 'supervision' && p.reason !== 'stopped' && p.reason !== 'declined' && p.reason !== 'unanswered' && p.reason !== 'withdrawn' && p.reason !== 'approved' && p.reason !== 'sensitive') || !Number.isInteger(p.applied) || p.applied < 0) return undefined;
  // A decline whose names did not survive still reads as a decline, in general words.
  if (p.reason === 'declined' || p.reason === 'unanswered' || p.reason === 'withdrawn') return { reason: p.reason, applied: p.applied, declined: declinedNames(p.declined) };
  return { reason: p.reason, applied: p.applied };
}

/** #666: the tool names a `paused` event or a saved entry says were declined: tool-name shaped
 *  strings only, each once, at most a few. Anything else is dropped. */
export function declinedNames(value: unknown): string[] {
  if (!Array.isArray(value)) return [];
  const names = value.filter((n): n is string => typeof n === 'string' && /^[\w.-]{1,80}$/.test(n));
  return Array.from(new Set(names)).slice(0, 8);
}

/** #3603: how core words its refusal of a message the model's context can never hold (noevia-rs#1018's wording). */
export const MESSAGE_TOO_LONG = 'This message is too long for the loaded model';

/** #3603: the messages that count as this chat's context. A user turn the server refused as too long stays on screen
 *  with its refusal, but no model read it, so it is not sent again and does not count in the chat's memory. It is told
 *  by the failed reply after it, which is saved with the transcript, so a reload reads it the same way. */
export function withoutRefusedTurns(messages: readonly Message[]): Message[] {
  return messages.filter((m, i) => {
    const reply = messages[i + 1];
    return !(m.role === 'user' && reply?.role === 'assistant' && reply.error === true && reply.failure?.startsWith(MESSAGE_TOO_LONG));
  });
}
