import type { CodeTask } from '../../shared/code/api';
import { readPref, writePref } from '../lib/persist';

// Which folder a task works in. A task's record does not say it yet (asked for: hub lanes/ui/code-start-shapes.md, 0a); only the start knows. So this device keeps what it
// started, and says nothing of a task it did not start. A server that says it is believed first.
const KEY = 'codeTaskFolders';
const KEPT = 200;
const all = (): [string, string][] => { const v = readPref<unknown>(KEY, []); return Array.isArray(v) ? v.filter((x): x is [string, string] => Array.isArray(x) && typeof x[0] === 'string' && typeof x[1] === 'string') : []; };
export const rememberFolder = (taskId: string, folder: string): void => writePref(KEY, [[taskId, folder], ...all().filter(([id]) => id !== taskId)].slice(0, KEPT));
/** What this device knows, for a whole list at once. */
export const foldersHere = (): ReadonlyMap<string, string> => new Map(all());
export const folderOf = (task: Pick<CodeTask, 'id' | 'folder'>, here = foldersHere()): string => task.folder?.name || (here.get(task.id) ?? '');

/** The folder used last on this device, for the account: the next task starts there. */
export const lastFolder = (user: string): string => { const v = readPref<unknown>(`codeFolder.${user}`, ''); return typeof v === 'string' ? v : ''; };
export const keepFolder = (user: string, folder: string): void => writePref(`codeFolder.${user}`, folder);
