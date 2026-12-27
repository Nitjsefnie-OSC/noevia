import { fetchInstalledModels } from '../../shared/api';
import { invalidateModelReads } from '../../shared/model-reads';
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
type WinState = { watching: Set<string>; handled: Map<string, { section: string; promise: Promise<Outcome> }>; unregInFlight: Promise<string[]> | null };

const byWindow = new WeakMap<Window, WinState>();
let fallback: WinState | null = null;
const winState = (): WinState => {
  if (typeof window === 'undefined') return (fallback ??= { watching: new Set(), handled: new Map(), unregInFlight: null });
  let s = byWindow.get(window);
  if (!s) { s = { watching: new Set(), handled: new Map(), unregInFlight: null }; byWindow.set(window, s); }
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

function isNewer(cand: DownloadJob, cur: DownloadJob, watching: ReadonlySet<string>): boolean {
  if (isRunning(cand) !== isRunning(cur)) return isRunning(cand);
  if (jobTime(cand) !== jobTime(cur)) return jobTime(cand) > jobTime(cur);
  if (watching.has(cand.id) !== watching.has(cur.id)) return watching.has(cand.id);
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
  state: WinState, attemptKey: string, section: string, doneFiles: readonly DownloadJob[],
  watchedIds: readonly string[], watchedFailed: boolean, self: () => Promise<Outcome>,
): Promise<Outcome> {
  const watched = watchedIds.length > 0;
  const primary = firstPartFilename(doneFiles);
  const name = baseName(primary);
  if (isAlwaysCompanion(primary)) {
    return { notice: watched ? notice(true, 'engine.get.helperDownloaded', name) : null, changed: watched, watchedFailed };
  }
  let unregistered: string[];
  try {
    unregistered = await (state.unregInFlight ??= fetchUnregistered().finally(() => { state.unregInFlight = null; }));
  } catch {
    if (state.handled.get(attemptKey)?.promise === self()) state.handled.delete(attemptKey);
    for (const id of watchedIds) state.watching.add(id);
    return { notice: notice(false, 'engine.get.setUpCheckFailed', name, watched), changed: false, watchedFailed };
  }
  const serverName = unregistered.find((n) => n === section);
  if (serverName) {
    const res = await setUpDownloaded(serverName);
    if (!watched && (res === 'existsReady' || res === 'exists')) return { notice: null, changed: true, watchedFailed };
    const m = setUpMessageKey(res);
    return { notice: notice(m.ok, m.key, name, m.needsAttention), changed: true, watchedFailed };
  }
  if (!watched) return { notice: null, changed: false, watchedFailed };
  invalidateModelReads();
  const installed = await fetchInstalledModels().catch(() => null);
  if (installed?.some((m) => m.name === section && !m.missingFile)) {
    return { notice: notice(true, 'engine.get.setUpReady', name), changed: true, watchedFailed };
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
    if (!prev || isNewer(j, prev, state.watching)) newestByFile.set(fk, j);
  }
  const bySection = new Map<string, DownloadJob[]>();
  for (const j of newestByFile.values()) {
    const sec = sectionFor(j.filename);
    if (sec) (bySection.get(sec) ?? bySection.set(sec, []).get(sec)!).push(j);
  }
  const deliver = (promise: Promise<Outcome>) => {
    if (watcher.has(promise)) return;
    watcher.add(promise);
    void promise.then((o) => { if (o.watchedFailed) cb.onWatchedFailed?.(); if (o.notice) cb.onNotice(o.notice); if (o.changed) cb.onChanged(); });
  };
  for (const [section, files] of bySection) {
    if (files.some(isRunning)) continue;
    const isMultiPart = files.some((j) => parseShardInfo(j.filename) !== null);
    const doneFiles = files.filter((j) => j.status === 'done');
    const anyFail = files.some(isFail);
    const attemptKey = `${section}\0${((isMultiPart && anyFail) || !doneFiles.length ? files : doneFiles).map((j) => `${j.id}:${j.status}`).sort().join('\0')}`;
    const existing = state.handled.get(attemptKey);
    if (existing) { for (const j of files) state.watching.delete(j.id); deliver(existing.promise); continue; }

    const watchedIds = files.filter((j) => state.watching.has(j.id)).map((j) => j.id);
    for (const id of watchedIds) state.watching.delete(id);
    const watchedFailed = watchedIds.length > 0 && files.some((j) => j.status === 'error');

    let promise!: Promise<Outcome>;
    if (isMultiPart && anyFail) {
      promise = Promise.resolve({ notice: watchedIds.length ? notice(false, 'engine.get.partsIncomplete', section, true) : null, changed: watchedIds.length > 0, watchedFailed });
    } else if (!doneFiles.length) {
      promise = Promise.resolve({ notice: null, changed: false, watchedFailed });
    } else {
      promise = resolveFinished(state, attemptKey, section, doneFiles, watchedIds, watchedFailed, () => promise);
    }
    state.handled.set(attemptKey, { section, promise });
    deliver(promise);
  }
}
