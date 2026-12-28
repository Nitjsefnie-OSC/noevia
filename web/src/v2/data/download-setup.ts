import { fetchInstalledModels } from '../../shared/api';
import { invalidateModelReads } from '../../shared/model-reads';
import { isPending } from '../../shared/model-residency';
import { fetchUnregistered, setUpDownloaded, type DownloadJob, type SetUpResult } from './engine-api';
import { isAlwaysCompanion, isHelperDownloadName, parseShardInfo, sectionFor } from './hf-paste';
import type { V2Key } from '../i18n';

export interface SetupNotice { ok: boolean; key: V2Key; name: string; needsAttention: boolean }
export interface ReconcileCallbacks {
  onNotice: (notice: SetupNotice) => void;
  onChanged: () => void;
  onWatchedFailed?: () => void;
}
type Outcome = { notice: SetupNotice | null; changed: boolean; watchedFailed: boolean };
/** One finished attempt. `failed`: how often the server's list couldn't be read for it; `again`: from when it may be asked for once more
 *  (on the clock that never jumps). `told`: whoever holds it has said that already. */
interface Entry { section: string; watchedIds: readonly string[]; promise: Promise<Outcome>; failed: number; again: number | null; told: object }
/** `begun`: in which order this window came to know the attempts, for jobs that carry no time. */
type WinState = { watching: Set<string>; handled: Map<string, Entry>; begun: Map<string, number> };
const NOTHING: Outcome = { notice: null, changed: false, watchedFailed: false };
/** After a list that couldn't be read: at once with the next update, then ever later. The jobs are read every two seconds while anything downloads. */
const AGAIN_MS = [0, 10_000, 60_000, 300_000];

const byWindow = new WeakMap<Window, WinState>();
let fallback: WinState | null = null;
const winState = (): WinState => {
  if (typeof window === 'undefined') return (fallback ??= { watching: new Set(), handled: new Map(), begun: new Map() });
  let s = byWindow.get(window);
  if (!s) { s = { watching: new Set(), handled: new Map(), begun: new Map() }; byWindow.set(window, s); }
  return s;
};

const isRunning = (j: DownloadJob) => j.status === 'queued' || j.status === 'downloading';
const isFail = (j: DownloadJob) => j.status === 'error' || j.status === 'canceled' || j.status === 'cancelled';
const jobTime = (j: DownloadJob) => (j.completedAt || 0) || (j.startedAt || 0);
const baseName = (p: string) => p.split('/').pop() ?? p;
const notice = (ok: boolean, key: V2Key, name: string, needsAttention = false): SetupNotice => ({ ok, key, name, needsAttention });

/** Forget dealt-with download attempts for a section (called on model delete or when a section runs again). */
export function forgetDownloadSetup(section: string): void {
  const { handled } = winState();
  for (const [k, entry] of handled) if (entry.section === section) handled.delete(k);
}

function isNewer(cand: DownloadJob, cur: DownloadJob, begun: ReadonlyMap<string, number>): boolean {
  if (isRunning(cand) !== isRunning(cur)) return isRunning(cand);
  if (jobTime(cand) !== jobTime(cur)) return jobTime(cand) > jobTime(cur);
  const a = begun.get(cand.id) ?? 0, b = begun.get(cur.id) ?? 0;
  if (a !== b) return a > b;
  return cand.status === 'done' || cur.status !== 'done';
}

/** Pick the canonical first-part filename for a section's finished files (part 1, else lowest part, else alphabetical). */
export function firstPartFilename(jobs: readonly DownloadJob[]): string {
  return [...jobs].sort((a, b) => {
    const sa = parseShardInfo(a.filename), sb = parseShardInfo(b.filename);
    return sa && sb && sa.part !== sb.part ? sa.part - sb.part : a.filename.localeCompare(b.filename);
  })[0]?.filename ?? '';
}

const SETUP_MESSAGES: Record<SetUpResult, { key: V2Key; ok: boolean; needsAttention: boolean }> = {
  ready: { key: 'engine.get.setUpReady', ok: true, needsAttention: false },
  existsReady: { key: 'engine.get.setUpReady', ok: true, needsAttention: false },
  exists: { key: 'engine.get.setUpExistsPending', ok: true, needsAttention: true },
  afterUnload: { key: 'engine.get.setUpLater', ok: true, needsAttention: true },
  savedNoReload: { key: 'engine.get.setUpNoReload', ok: true, needsAttention: true },
  busy: { key: 'engine.get.setUpBusy', ok: false, needsAttention: true },
  removed: { key: 'engine.get.setUpRemoved', ok: false, needsAttention: true },
  failed: { key: 'engine.get.setUpFailed', ok: false, needsAttention: true },
};
export const setUpMessageKey = (result: SetUpResult) => SETUP_MESSAGES[result];

export type DownloadWatcher = WeakSet<object>;
export const createDownloadWatcher = (): DownloadWatcher => new WeakSet();

async function resolveFinished(
  entry: Entry, doneFiles: readonly DownloadJob[], watchedFailed: boolean, ask: () => Promise<string[]>, current: () => boolean,
): Promise<Outcome> {
  const { section } = entry, watched = entry.watchedIds.length > 0;
  const primary = firstPartFilename(doneFiles);
  const name = baseName(primary);
  if (isAlwaysCompanion(primary)) {
    return { notice: watched ? notice(true, 'engine.get.helperDownloaded', name) : null, changed: watched, watchedFailed };
  }
  let unregistered: string[];
  try {
    unregistered = await ask();
  } catch {
    if (!current()) return NOTHING;
    entry.again = performance.now() + AGAIN_MS[Math.min(entry.failed, AGAIN_MS.length - 1)]!;
    entry.failed += 1;
    return { notice: notice(false, 'engine.get.setUpCheckFailed', name, watched), changed: false, watchedFailed };
  }
  // Removed or downloaded again meanwhile: nothing is set up for it, and nothing is said about it.
  if (!current()) return NOTHING;
  const serverName = unregistered.find((n) => n === section);
  if (serverName) {
    const res = await setUpDownloaded(serverName);
    if (!current()) return { ...NOTHING, changed: true };
    if (!watched && (res === 'existsReady' || res === 'exists')) return { notice: null, changed: true, watchedFailed };
    const m = setUpMessageKey(res);
    return { notice: notice(m.ok, m.key, name, m.needsAttention), changed: true, watchedFailed };
  }
  if (!watched) return { notice: null, changed: false, watchedFailed };
  invalidateModelReads();
  const installed = await fetchInstalledModels().catch(() => null);
  if (!current()) return NOTHING;
  const here = installed?.find((m) => m.name === section && !m.missingFile);
  if (here) {
    return { notice: isPending(here) ? notice(true, 'engine.get.setUpLater', name, true) : notice(true, 'engine.get.setUpReady', name), changed: true, watchedFailed };
  }
  const bytes = doneFiles.reduce((sum, j) => sum + (j.bytes ?? 0), 0) || null;
  const key: V2Key = isHelperDownloadName(primary, bytes) ? 'engine.get.helperDownloaded' : 'engine.get.downloadedOnly';
  return { notice: notice(true, key, name), changed: true, watchedFailed };
}

/** Shared server-driven download reconciliation used identically by DownloadsTray and Engine RealDownloads.
 *  The server's `unregistered` list decides what is set up; the name rule is only for screen wording. */
export function reconcileDownloads(jobs: readonly DownloadJob[], watcher: DownloadWatcher, cb: ReconcileCallbacks): void {
  const state = winState();
  const newestByFile = new Map<string, DownloadJob>();
  // Known for the first time, or running again: newer than all before. What runs now is newer than what had ended when this window first looked.
  const next = Math.max(0, ...state.begun.values()) + 1;
  for (const j of jobs) if (isRunning(j) ? !state.watching.has(j.id) : !state.begun.has(j.id)) state.begun.set(j.id, isRunning(j) ? next + 1 : next);
  for (const j of jobs) {
    if (isRunning(j)) {
      state.watching.add(j.id);
      const sec = sectionFor(j.filename);
      if (sec) forgetDownloadSetup(sec);
      for (const k of state.handled.keys()) if (k.includes(`\0${j.id}:`)) state.handled.delete(k);
    }
    if (!/\.gguf$/i.test(j.filename)) continue;
    const fk = baseName(j.filename).toLowerCase();
    const prev = newestByFile.get(fk);
    if (!prev || isNewer(j, prev, state.begun)) newestByFile.set(fk, j);
  }
  const bySection = new Map<string, DownloadJob[]>();
  for (const j of newestByFile.values()) {
    const sec = sectionFor(j.filename);
    if (sec) (bySection.get(sec) ?? bySection.set(sec, []).get(sec)!).push(j);
  }
  // One question for all that is finished in this update. Never the answer to an earlier one: it wouldn't know a file that finished since.
  let asked: Promise<string[]> | null = null;
  const ask = () => (asked ??= fetchUnregistered());
  const deliver = ({ promise, told }: Entry) => {
    if (watcher.has(promise)) return;
    watcher.add(promise);
    void promise.then((o) => { if (o.watchedFailed) cb.onWatchedFailed?.(); if (o.notice && !(o.notice.key === 'engine.get.setUpCheckFailed' && watcher.has(told))) cb.onNotice(o.notice); if (o.notice) watcher.add(told); if (o.changed) cb.onChanged(); });
  };
  for (const [section, files] of bySection) {
    if (files.some(isRunning)) continue;
    const isMultiPart = files.some((j) => parseShardInfo(j.filename) !== null);
    const doneFiles = files.filter((j) => j.status === 'done');
    const anyFail = files.some(isFail);
    const attemptKey = `${section}\0${((isMultiPart && anyFail) || !doneFiles.length ? files : doneFiles).map((j) => `${j.id}:${j.status}`).sort().join('\0')}`;
    const existing = state.handled.get(attemptKey);
    // Asked again only by one who has had the last answer: two that watch the same download share it. That it failed, each says once: a tray he has closed stays closed.
    if (existing && !(existing.again !== null && watcher.has(existing.promise) && performance.now() >= existing.again)) { for (const j of files) state.watching.delete(j.id); deliver(existing); continue; }

    const watchedIds = existing?.watchedIds ?? files.filter((j) => state.watching.has(j.id)).map((j) => j.id);
    for (const id of watchedIds) state.watching.delete(id);
    const watchedFailed = !existing && watchedIds.length > 0 && files.some((j) => j.status === 'error');

    const entry: Entry = { section, watchedIds, promise: Promise.resolve(NOTHING), failed: existing?.failed ?? 0, again: null, told: existing?.told ?? {} };
    state.handled.set(attemptKey, entry);
    if (isMultiPart && anyFail) {
      entry.promise = Promise.resolve({ notice: watchedIds.length ? notice(false, 'engine.get.partsIncomplete', section, true) : null, changed: watchedIds.length > 0, watchedFailed });
    } else if (!doneFiles.length) {
      entry.promise = Promise.resolve({ ...NOTHING, watchedFailed });
    } else {
      entry.promise = resolveFinished(entry, doneFiles, watchedFailed, ask, () => state.handled.get(attemptKey) === entry);
    }
    deliver(entry);
  }
}
