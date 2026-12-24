// "Waiting for you": the rules of the line above every page and of the page it opens. Pure, no React and no words: tests/client/v2-waiting.test.cjs loads it directly.
import type { ActiveTask } from '../../shared/code/active-tasks';

export type WaitingPlace = 'code' | 'agents';
/** One question the server says is open. Never what it asks about: that is only on its own card, where it is answered. */
export interface WaitingItem {
  /** One per question, whatever list it was read from. */
  key: string;
  place: WaitingPlace;
  title: string;
  /** The project, or an agents' channel he made. */
  where: string;
  /** Code only: the kind of action, as the server names it. */
  action: string | null;
  /** The address of the page with the original card. */
  hash: string;
}
/** What was read from one place. `failed`: the last try did not work, so what is here may be old. `locked`: the Diary read lock is on and the server says nothing. */
export interface WaitingRead { items: WaitingItem[]; failed: boolean; locked: boolean; loaded: boolean }

const address = (...parts: string[]): string => `#/${parts.map(encodeURIComponent).join('/')}`;

/** The one that has waited longest first: a question nobody answers ends as a no. */
export function codeWaits(tasks: readonly ActiveTask[]): WaitingItem[] {
  return tasks.filter((x) => x.status === 'waiting_approval').sort((a, b) => a.updatedAt - b.updatedAt)
    .map((x) => ({ key: `code/${x.id}`, place: 'code', title: x.title ?? '', where: x.projectName ?? '', action: x.approvalAction, hash: address('code', x.projectId, x.id) }));
}

const OWN_CHANNELS = ['brief', 'tasks'];
/** A run that needs an answer and its question are one thing: a run has one open question at most. */
export function agentWaits(runs: readonly { id: string; title: string; channel: string; state: string; archived: boolean; createdAt?: number }[]): WaitingItem[] {
  return runs.filter((x) => x.state === 'needs-input' && !x.archived).sort((a, b) => (a.createdAt ?? 0) - (b.createdAt ?? 0))
    .map((x) => ({ key: `agents/${x.id}`, place: 'agents', title: x.title, where: OWN_CHANNELS.includes(x.channel) ? '' : `#${x.channel}`, action: null, hash: address('agents', 'tasks', x.id) }));
}

/** What the line says: a number, that it is not known, or nothing. Only what was read just now is counted. The page of the one thing that waits needs no line to it. */
export function waitingLine(reads: readonly WaitingRead[], hash: string): number | 'unknown' | null {
  const items = reads.flatMap((r) => (r.failed ? [] : r.items));
  if (items.length === 1 && items[0].hash === hash) return null;
  return items.length || (reads.some((r) => r.failed) ? 'unknown' : null);
}
