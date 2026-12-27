// S5 "Get a model with fit" (plan 2026-12-02-single-pane-models-providers §5 S5, A3, A5, A7): searching the hub through the server, and the auto-tune queue a
// finished download joins. The browser never calls the hub: the model service's `search` route does (administrators only, through /api/model-manager).
import { assertMayTune } from './engine-api';
import { apiFetch } from '../../shared/api';
import { mm } from '../../shared/models/mm';
import { GetModelError, hubRefusal } from './engine-api';
import type { Placement } from './model-fit';

/** Sent when a download was queued from this browser, so the downloads tray reads the server again at once. */
export const DOWNLOADS_CHANGED = 'noevia:downloads-changed';
export const notifyDownloadsChanged = () => window.dispatchEvent(new Event(DOWNLOADS_CHANGED));

/** One repository the search found: its id, publisher, how often it was downloaded, the files of it already in the models folder, its smallest file's size,
 *  and whether its publisher is on the server's trusted list (null when the server did not say). Fit is NEVER taken from the search's fixed 6 GB budget. */
export interface HubResult {
  repo: string;
  owner: string;
  downloads: number;
  have: string[];
  smallest: number | null;
  trusted: boolean | null;
}

/** Search answer from GET /api/model-manager/search, keeping counts and trusted publishers so nothing is hidden without a word. */
export interface HubSearchResult {
  results: HubResult[];
  found: number;
  shown: number;
  hiddenUntrusted: number;
  trustedList: string[];
}

const num = (v: unknown) => (typeof v === 'number' && Number.isFinite(v) ? v : 0);
const ownerOf = (repo: string, raw: unknown): string => {
  if (typeof raw === 'string' && raw.trim()) return raw.trim();
  const slash = repo.indexOf('/');
  return slash > 0 ? repo.slice(0, slash) : '';
};

/** The hub's own search page for these words (GGUF repositories only): the way out when the person would rather look there and paste a link back. */
export const hubSearchUrl = (q: string): string => {
  const words = q.trim();
  return `https://huggingface.co/models?library=gguf${words ? `&search=${encodeURIComponent(words)}` : ''}`;
};

/** `signal` stops a search the person has typed past or stopped: it then rejects with an AbortError, which is not a failure to show.
 *  Asks for all publishers by default (`trustedOnly=false`) so nothing is hidden silently; untrusted publishers are marked in the list. */
export async function searchHub(q: string, signal?: AbortSignal, options?: { trustedOnly?: boolean }): Promise<HubSearchResult> {
  const trustedOnly = options?.trustedOnly === true;
  let v: { results?: unknown; counts?: unknown; trusted?: unknown; error?: unknown };
  // showUnsuitable + trustedOnly=false: every result comes back, fit is judged here from real hardware/plan (never search's 6 GB),
  // and untrusted publishers are clearly marked with an extra confirmation before downloading.
  try {
    v = await mm(`search?q=${encodeURIComponent(q)}&limit=20&showUnsuitable=true&trustedOnly=${trustedOnly ? 'true' : 'false'}`, { signal });
  } catch (e) {
    if (signal?.aborted) throw e;
    const status = (e as { status?: number })?.status ?? 0;
    throw new GetModelError(status, status === 429 ? 'rateLimited' : undefined);
  }
  if (typeof v.error === 'string' && v.error) throw new GetModelError(502, hubRefusal(v.error));
  const trustedList = Array.isArray(v.trusted)
    ? v.trusted.filter((s): s is string => typeof s === 'string' && s.trim().length > 0).map((s) => s.toLowerCase())
    : [];
  const trustedSet = new Set(trustedList);
  const rows = Array.isArray(v.results) ? v.results : [];
  const results: HubResult[] = rows
    .filter((r): r is Record<string, unknown> => !!r && typeof r === 'object' && typeof (r as { id?: unknown }).id === 'string')
    .map((r) => {
      const repo = r.id as string;
      const owner = ownerOf(repo, r.owner);
      const optionsList = (Array.isArray(r.options) ? r.options : []) as { bytes?: unknown }[];
      const sized = optionsList.filter((o) => num(o.bytes) > 0).sort((a, b) => num(a.bytes) - num(b.bytes));
      const smallest = sized[0];
      const trusted: boolean | null = typeof r.trusted === 'boolean'
        ? r.trusted
        : trustedSet.size > 0 && owner
          ? trustedSet.has(owner.toLowerCase())
          : null;
      return {
        repo,
        owner,
        downloads: num(r.downloads),
        have: Array.isArray(r.downloaded) ? r.downloaded.filter((f): f is string => typeof f === 'string') : [],
        smallest: smallest ? num(smallest.bytes) : null,
        trusted,
      };
    });
  const counts = (v.counts && typeof v.counts === 'object' ? v.counts : null) as Record<string, unknown> | null;
  const hiddenUntrusted = counts ? Math.max(0, Math.floor(num(counts.hiddenUntrusted))) : 0;
  const shown = counts && typeof counts.shown === 'number' && Number.isFinite(counts.shown) ? Math.max(0, Math.floor(counts.shown)) : results.length;
  const found = counts && typeof counts.found === 'number' && Number.isFinite(counts.found) ? Math.max(results.length, Math.floor(counts.found)) : results.length + hiddenUntrusted;
  return { results, found, shown, hiddenUntrusted, trustedList };
}

/** What the server read from a finished model's card (its README, generation_config.json and chat template): the sampling it recommends, its kind. */
export interface CardFacts { sampling: Record<string, number>; kind: string | null; chatTemplate: boolean | null; contextLength: number | null }
/** One auto-tune waiting for the owner's OK (it never starts by itself), running, or finished. */
export interface QueuedTune { id: string; model: string; repo: string; file: string; state: 'waiting' | 'running' | 'done' | 'failed'; reason: string | null; card: CardFacts | null }

const STATES = ['waiting', 'running', 'done', 'failed'] as const;
function cardOf(raw: unknown): CardFacts | null {
  if (!raw || typeof raw !== 'object') return null;
  const c = raw as Record<string, unknown>;
  const sampling: Record<string, number> = {};
  if (c.sampling && typeof c.sampling === 'object') {
    for (const [k, val] of Object.entries(c.sampling as Record<string, unknown>)) if (typeof val === 'number' && Number.isFinite(val)) sampling[k] = val;
  }
  return {
    sampling,
    kind: typeof c.kind === 'string' && c.kind ? c.kind : null,
    chatTemplate: typeof c.chatTemplate === 'boolean' ? c.chatTemplate : null,
    contextLength: typeof c.contextLength === 'number' && c.contextLength > 0 ? c.contextLength : null,
  };
}

/** GET /api/model-manager/card: the settings the model card recommends for one file, before it is downloaded. Null when the server has no such answer
 *  (404 on a server without the route, or any other refusal) or the card says nothing usable: the section is then not shown. */
export async function fetchModelCard(repo: string, file: string, signal?: AbortSignal): Promise<CardFacts | null> {
  const r = await apiFetch(`/api/model-manager/card?repo=${encodeURIComponent(repo)}&file=${encodeURIComponent(file)}`, { signal });
  if (!r.ok) return null;
  const v = (await r.json().catch(() => null)) as Record<string, unknown> | null;
  if (!v || typeof v.error === 'string') return null;
  const card = cardOf(v.card ?? v);
  return card && (Object.keys(card.sampling).length > 0 || card.kind || card.contextLength || card.chatTemplate !== null) ? card : null;
}

/** GET /api/models/hardware as it came (model-fit reads it). Null when this server has no such route or refuses. */
export async function fetchServerHardware(): Promise<unknown> {
  const r = await apiFetch('/api/models/hardware');
  return r.ok ? r.json().catch(() => null) : null;
}

export interface PlanReason { knob: string; value: string; why: string }
/** What the server would do with one file under a placement: whether it fits, which cards it uses and which it leaves free, the memory it expects, and why. */
export interface ModelPlan {
  fits: boolean; problem: string | null; devices: number[]; keptFree: number[];
  estimate: { gpuMib: number; ramMib: number; weightsMib: number; kvMib: number } | null; reasons: PlanReason[];
}
/** `absent`: this server makes no plans (404, or not for this person), so the section is not shown. `failed`: it makes plans but not this one. */
export type PlanAnswer = { state: 'ready'; plan: ModelPlan } | { state: 'absent' } | { state: 'failed' };

const indexes = (v: unknown) => (Array.isArray(v) ? v.filter((n): n is number => Number.isInteger(n) && n >= 0) : []);
export function planOf(raw: unknown): ModelPlan | null {
  if (!raw || typeof raw !== 'object') return null;
  const p = raw as Record<string, unknown>;
  if (typeof p.fits !== 'boolean') return null;
  const e = (p.estimate && typeof p.estimate === 'object' ? p.estimate : null) as Record<string, unknown> | null;
  const reasons = (Array.isArray(p.reasons) ? p.reasons : []) as Record<string, unknown>[];
  return {
    fits: p.fits,
    problem: typeof p.problem === 'string' && p.problem ? p.problem : null,
    devices: indexes(p.devices),
    keptFree: indexes(p.keptFree),
    estimate: e ? { gpuMib: num(e.gpuMib), ramMib: num(e.ramMib), weightsMib: num(e.weightsMib), kvMib: num(e.kvMib) } : null,
    reasons: reasons.filter((r) => !!r && typeof r.knob === 'string' && typeof r.why === 'string' && !!r.why)
      .map((r) => ({ knob: r.knob as string, value: typeof r.value === 'string' || typeof r.value === 'number' ? String(r.value) : '', why: r.why as string })),
  };
}

/** POST /api/models/plan {repo, file, mode}. Reads only: nothing is downloaded or changed. */
export async function fetchModelPlan(repo: string, file: string, mode: Placement, signal?: AbortSignal): Promise<PlanAnswer> {
  const r = await apiFetch('/api/models/plan', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ repo, file, mode }), signal });
  if (r.status === 404 || r.status === 405 || r.status === 401 || r.status === 403) return { state: 'absent' };
  if (!r.ok) return { state: 'failed' };
  const plan = planOf(await r.json().catch(() => null));
  return plan ? { state: 'ready', plan } : { state: 'absent' };
}

/** GET /api/models/autotune/queue. Null when the server has no queue yet (404): the tray then shows downloads only. */
export async function fetchTuneQueue(): Promise<QueuedTune[] | null> {
  const r = await apiFetch('/api/models/autotune/queue');
  if (r.status === 404) return null;
  if (!r.ok) throw new GetModelError(r.status);
  const v = (await r.json().catch(() => ({}))) as { items?: unknown };
  const items = Array.isArray(v.items) ? v.items : [];
  return items.filter((i): i is Record<string, unknown> => !!i && typeof i === 'object' && typeof (i as { id?: unknown }).id === 'string').map((i) => ({
    id: i.id as string,
    model: typeof i.model === 'string' ? i.model : '',
    repo: typeof i.repo === 'string' ? i.repo : '',
    file: typeof i.file === 'string' ? i.file : '',
    state: (STATES as readonly unknown[]).includes(i.state) ? (i.state as QueuedTune['state']) : 'waiting',
    reason: typeof i.reason === 'string' && i.reason ? i.reason : null,
    card: cardOf(i.card),
  }));
}

/** The owner's OK for one queued auto-tune: POST /api/models/autotune/queue/{id}/start (local chat pauses while it runs, which the button says). */
export async function startQueuedTune(id: string, model: string): Promise<void> {
  await assertMayTune([model]);
  const r = await apiFetch(`/api/models/autotune/queue/${encodeURIComponent(id)}/start`, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ confirmPause: true }) });
  if (!r.ok) throw new GetModelError(r.status);
}
