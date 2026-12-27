import { setUpDownloaded, type DownloadJob, type SetUpResult } from './engine-api';
import { classifyDownloadFile, parseShardInfo, sectionFor } from './hf-paste';
import type { V2Key } from '../i18n';

/** Per-window settled setup result cache so multiple watchers (DownloadsTray + Engine RealDownloads)
 *  never POST safe-defaults twice for the same finished download and always render the exact same result. */
const cachesByWindow = new WeakMap<Window, Map<string, Promise<SetUpResult>>>();
const fallbackCache = new Map<string, Promise<SetUpResult>>();

function cacheMap(): Map<string, Promise<SetUpResult>> {
  if (typeof window === 'undefined') return fallbackCache;
  let m = cachesByWindow.get(window);
  if (!m) {
    m = new Map();
    cachesByWindow.set(window, m);
  }
  return m;
}

const isRunningStatus = (status: string) => status === 'queued' || status === 'downloading';
const isFailedOrCancelled = (status: string) => status === 'error' || status === 'canceled' || status === 'cancelled';

/** If a job id is seen actively running again (e.g. reused in tests), clear any old settled entry mentioning it. */
export function noteDownloadRunning(jobId: string, filename: string): void {
  const m = cacheMap();
  const needle = `${jobId}\0${filename}`;
  for (const key of Array.from(m.keys())) {
    if (key === needle || key.includes(`\0${jobId}\0`) || key.endsWith(`\0${jobId}`)) m.delete(key);
  }
}

/** Run setUpDownloaded ONCE per finished download group (keyed by job ids + primary filename) and remember
 *  the settled Promise/result for every watcher in the same window. */
export function setUpOnceForJobs(jobIds: readonly string[], primaryFilename: string): Promise<SetUpResult> {
  const sorted = [...new Set(jobIds)].sort();
  const key = `${primaryFilename}\0${sorted.join('\0')}`;
  const m = cacheMap();
  const existing = m.get(key);
  if (existing) return existing;
  const run = setUpDownloaded(primaryFilename);
  m.set(key, run);
  return run;
}

export type FinishedGroupAction =
  | { kind: 'setup'; section: string; primaryFilename: string; jobIds: string[]; watched: boolean }
  | { kind: 'incompleteParts'; section: string; displayName: string; jobIds: string[] }
  | { kind: 'helper'; section: string; displayName: string; jobIds: string[] };

export interface WatchTracker {
  watching: Set<string>;
  seen: Set<string>;
  handledGroups: Set<string>;
}

export function createWatchTracker(): WatchTracker {
  return { watching: new Set(), seen: new Set(), handledGroups: new Set() };
}

/** Pick the canonical first-part filename for a multi-part group (part 1, else lowest part number, else lexicographically first). */
export function firstPartFilename(jobs: readonly DownloadJob[]): string {
  const sorted = [...jobs].sort((a, b) => {
    const sa = parseShardInfo(a.filename);
    const sb = parseShardInfo(b.filename);
    if (sa && sb && sa.part !== sb.part) return sa.part - sb.part;
    return a.filename.localeCompare(b.filename);
  });
  return sorted[0]?.filename ?? '';
}

/** Evaluate the full download job list for one watcher (DownloadsTray or Engine RealDownloads):
 *  - Tracks running jobs in `tracker.watching` / `tracker.seen`.
 *  - Waits until ALL parts of a multi-part model finish before returning a single `setup` action under the first part's name.
 *  - If any part of a watched multi-part model fails or is cancelled, emits `incompleteParts` and NEVER sets up.
 *  - Never sets up helper files (drafters, projectors, control/steering vectors, imatrix) — prefers server `kind` over filename —
 *    and emits a plain `helper` notice for watched helper downloads.
 *  - Returns `unwatchedModelGroups` for jobs that were already `done` on first load so the caller can check `fetchUnregistered()`. */
export function planDownloadActions(
  jobs: readonly DownloadJob[],
  tracker: WatchTracker,
  kindOf?: (job: DownloadJob) => string | null | undefined,
): {
  actions: FinishedGroupAction[];
  unwatchedModels: Array<{ section: string; primaryFilename: string; jobIds: string[] }>;
  watchedFailed: boolean;
} {
  const actions: FinishedGroupAction[] = [];
  const unwatchedModels: Array<{ section: string; primaryFilename: string; jobIds: string[] }> = [];
  let watchedFailed = false;

  // 1. Update running state first so multi-part siblings see every running id.
  for (const j of jobs) {
    if (isRunningStatus(j.status)) {
      tracker.watching.add(j.id);
      tracker.seen.add(j.id);
      noteDownloadRunning(j.id, j.filename);
    }
  }

  // 2. Group settled jobs by section (for .gguf files) to coordinate sharded parts.
  const bySection = new Map<string, DownloadJob[]>();
  for (const j of jobs) {
    const sec = sectionFor(j.filename);
    if (!sec) continue;
    const list = bySection.get(sec);
    if (list) list.push(j);
    else bySection.set(sec, [j]);
  }

  for (const [section, group] of bySection.entries()) {
    const anyRunning = group.some((j) => isRunningStatus(j.status));
    if (anyRunning) continue; // Multi-part (or active single): wait until every part finishes or stops.

    const jobIds = group.map((j) => j.id).sort();
    const groupKey = `${section}\0${jobIds.join('\0')}`;
    const anyWatched = group.some((j) => tracker.watching.has(j.id));
    const anyUnseen = group.some((j) => !tracker.seen.has(j.id));
    const hadError = group.some((j) => j.status === 'error');
    const hadFailOrCancel = group.some((j) => isFailedOrCancelled(j.status));
    const allDone = group.every((j) => j.status === 'done');

    // Clear watching / mark seen now that nothing in this group is still running.
    for (const j of group) {
      if (tracker.watching.has(j.id)) {
        tracker.watching.delete(j.id);
        if (j.status === 'error') watchedFailed = true;
      }
      tracker.seen.add(j.id);
    }

    if (tracker.handledGroups.has(groupKey)) continue;

    // Determine expected shard total if any job carries a shard suffix.
    const shardInfos = group.map((j) => parseShardInfo(j.filename)).filter((s): s is { part: number; total: number } => s !== null);
    const isMultiPart = group.length > 1 || shardInfos.length > 0;
    const expectedTotal = shardInfos.length > 0 ? Math.max(...shardInfos.map((s) => s.total)) : group.length;
    const doneParts = new Set(group.filter((j) => j.status === 'done').map((j) => parseShardInfo(j.filename)?.part ?? 1));
    const allPartsDone = allDone && (!isMultiPart || (shardInfos.length === 0 ? group.length > 0 : doneParts.size >= expectedTotal));

    const primaryFilename = firstPartFilename(group);
    const displayName = primaryFilename.split('/').pop() ?? primaryFilename;
    const explicitKind = group.map((j) => j.kind ?? kindOf?.(j) ?? null).find((k) => !!k) ?? null;
    const role = classifyDownloadFile(primaryFilename, explicitKind);

    if (isMultiPart && hadFailOrCancel) {
      tracker.handledGroups.add(groupKey);
      if (anyWatched) {
        actions.push({ kind: 'incompleteParts', section, displayName: section, jobIds });
      }
      continue;
    }

    if (!allPartsDone) {
      // Missing parts (e.g. only 1 of 2 parts present without the rest finished): never set up.
      if (anyWatched && hadError) watchedFailed = true;
      continue;
    }

    tracker.handledGroups.add(groupKey);

    if (role === 'helper') {
      if (anyWatched) actions.push({ kind: 'helper', section, displayName, jobIds });
      continue;
    }
    if (role !== 'model') continue;

    if (anyWatched) {
      actions.push({ kind: 'setup', section, primaryFilename, jobIds, watched: true });
    } else if (anyUnseen) {
      unwatchedModels.push({ section, primaryFilename, jobIds });
    }
  }

  return { actions, unwatchedModels, watchedFailed };
}

/** Map a SetUpResult to its honest localized message key and ok/attention flags (shared by Tray and Engine Downloads). */
export function setUpMessageKey(result: SetUpResult): { key: V2Key; ok: boolean; needsAttention: boolean } {
  switch (result) {
    case 'ready':
    case 'existsReady':
      return { key: 'engine.get.setUpReady', ok: true, needsAttention: false };
    case 'exists':
      return { key: 'engine.get.setUpExistsPending', ok: true, needsAttention: true };
    case 'afterUnload':
      return { key: 'engine.get.setUpLater', ok: true, needsAttention: true };
    case 'savedNoReload':
      return { key: 'engine.get.setUpNoReload', ok: true, needsAttention: true };
    case 'busy':
      return { key: 'engine.get.setUpBusy', ok: false, needsAttention: true };
    case 'removed':
      return { key: 'engine.get.setUpRemoved', ok: false, needsAttention: true };
    case 'failed':
      return { key: 'engine.get.setUpFailed', ok: false, needsAttention: true };
  }
}
