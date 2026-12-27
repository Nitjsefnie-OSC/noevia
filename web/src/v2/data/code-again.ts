import type { CodeState, CodeTask, StartTask } from '../../shared/code/api';
import { isMessageStart } from '../lib/code-tab-model';
import { keepFolder, rememberFolder } from './code-folder';
import { keepStart, keptStart } from './code-kept-starts';

// What a task was started with, so that one that ended can be tried again with one press. The server keeps only the first 120 characters of the message.
// The whole start, with its way out to the network, lives as long as the page is open.
const started = new Map<string, { user: string; body: StartTask }>();

/** A task has started: where it works, and with what. */
export function rememberStart(user: string, id: string, body: StartTask): void {
  rememberFolder(user, id, body.repository);
  keepFolder(user, body.repository);
  started.set(id, { user, body });
  keepStart(user, id, body);
}

/** Whether this server still offers all that the task was started with. */
const offered = (b: StartTask, state: CodeState): boolean => state.repositories.some((r) => r.id === b.repository) && b.capabilities.every((a) => state.capabilities.includes(a)) && (!b.harness || state.harnesses.some((h) => h.id === b.harness));

/** How a task can be tried again: `body`, exactly as it was started; or only its `words`, for the message box, where he chooses the rest anew; or not at all, when nobody
 *  here has all of its words. */
export function startAgain(user: string, task: CodeTask, state: CodeState): { body: StartTask } | { words: string } | null {
  const here = started.get(task.id);
  if (here && here.user === user) return offered(here.body, state) ? { body: here.body } : { words: here.body.prompt };
  const kept = keptStart(user, task.id);
  if (kept) return kept.whole && offered(kept.body, state) ? { body: kept.body } : { words: kept.body.prompt };
  return task.task && !isMessageStart(task) ? { words: task.task } : null;
}
/** For tests: the page was loaded anew. */
export function forgetStarts(): void { started.clear(); }
