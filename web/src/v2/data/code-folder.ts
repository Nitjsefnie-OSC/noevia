import type { CodeTask } from '../../shared/code/api';
import { dropPref, readPref, writePref } from '../lib/persist';

// Which folder a task works in. A task's record does not say it yet (asked for: hub lanes/ui/code-start-shapes.md, 0a); only the start knows. So this device keeps what it
// started, for each account, and says nothing of a task it did not start. A server that says it is believed first.
const KEPT = 200;
const keyOf = (user: string) => `codeTaskFolders.${user}`;
const all = (user: string): [string, string][] => {
  dropPref('codeTaskFolders'); // a list without an account, from before this was kept for each: nobody can say whose it is
  const v = readPref<unknown>(keyOf(user), []);
  return user && Array.isArray(v) ? v.filter((x): x is [string, string] => Array.isArray(x) && typeof x[0] === 'string' && typeof x[1] === 'string') : [];
};
export const rememberFolder = (user: string, taskId: string, folder: string): void => { if (user) writePref(keyOf(user), [[taskId, folder], ...all(user).filter(([id]) => id !== taskId)].slice(0, KEPT)); };
/** What this device knows for this account, for a whole list at once. */
export const foldersHere = (user: string): ReadonlyMap<string, string> => new Map(all(user));
export const folderOf = (task: Pick<CodeTask, 'id' | 'folder'>, here: ReadonlyMap<string, string>): string => task.folder?.name || (here.get(task.id) ?? '');

/** The folder used last on this device, for the account: the next task starts there. */
export const lastFolder = (user: string): string => { const v = readPref<unknown>(`codeFolder.${user}`, ''); return typeof v === 'string' ? v : ''; };
export const keepFolder = (user: string, folder: string): void => writePref(`codeFolder.${user}`, folder);
