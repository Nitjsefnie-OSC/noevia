import { useSyncExternalStore } from 'react';
import { readPref, writePref } from '../lib/persist';

// The project the next task is listed under. What that project shares into Code goes to the coding assistant, so it must be the one he comes from: it is set by a start, by
// "Listed under", by the line on a project's page, and by narrowing the list to a project. Every page that is open hears of it.
const KEY = 'codeProject';
const listeners = new Set<() => void>();
export const lastProject = (): string => { const v = readPref<unknown>(KEY, ''); return typeof v === 'string' ? v : ''; };
export function setLastProject(id: string): void { writePref(KEY, id); for (const l of [...listeners]) l(); }
const listen = (l: () => void) => { listeners.add(l); return () => { listeners.delete(l); }; };
export const useLastProject = (): string => useSyncExternalStore(listen, lastProject);
