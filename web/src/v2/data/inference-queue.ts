// The line for the model: what the router says about a turn that has to wait (a `queue` event on the chat stream) and the whole line's size (GET /api/inference/queue,
// for the small "AI busy" pill). Both are read defensively and nothing is made up: a place that is not a whole number >= 1 is no place, a missing wait is no wait.
import { useSyncExternalStore } from 'react';
import { apiFetch } from '../../shared/api';
import { anyChatStreaming, subscribeStreaming } from './streaming-state';

export interface QueueInfo {
  state: 'queued' | 'swapping';
  /** 1 = next. */
  position: number;
  /** Seconds the router expects the wait to take; null when it does not say. */
  etaS: number | null;
}

const MAX_POSITION = 10000;
const MAX_ETA_S = 86400;
const wholeSeconds = (v: unknown): number | null => (typeof v === 'number' && Number.isFinite(v) && v >= 0 && v <= MAX_ETA_S ? Math.round(v) : null);

/** A `queue` stream event as a place in line, or null when it names no place (never shown, never invented). Reads `etaS` or `eta_s`; ignores the server's own label text. */
export function parseQueueEvent(ev: unknown): QueueInfo | null {
  if (!ev || typeof ev !== 'object') return null;
  const v = ev as Record<string, unknown>;
  const position = v.position;
  if (typeof position !== 'number' || !Number.isInteger(position) || position < 1 || position > MAX_POSITION) return null;
  return { state: v.state === 'swapping' ? 'swapping' : 'queued', position, etaS: wholeSeconds(v.etaS ?? v.eta_s) };
}

/** The status lines a turn gets once it has left the line: its last place there would hide them ("Switching model, #1 in line" for as long as the model loads). */
export const endsQueue = (statusId: unknown): boolean => statusId === 'loadingModel' || statusId === 'modelReady' || statusId === 'waitingEngine';

/** The gate let the turn through (position 0): it is with the model now and has no place in line any more. */
export const isPrefill = (ev: unknown): boolean => !!ev && typeof ev === 'object' && (ev as { state?: unknown }).state === 'prefill';

export interface QueueSize { waiting: number; running: number; swapping: boolean; etaS: number | null }

/** GET /api/inference/queue as it came; null when it is not that shape. */
export function parseQueueSize(v: unknown): QueueSize | null {
  if (!v || typeof v !== 'object') return null;
  const r = v as Record<string, unknown>;
  const count = (x: unknown): number | null => (typeof x === 'number' && Number.isInteger(x) && x >= 0 && x <= MAX_POSITION ? x : null);
  const waiting = count(r.waiting);
  if (waiting === null) return null;
  return { waiting, running: count(r.running) ?? 0, swapping: r.swapping === true, etaS: wholeSeconds(r.etaS) };
}

export type QueueRead = { kind: 'size'; size: QueueSize } | { kind: 'missing' } | { kind: 'failed' };

export async function fetchQueueSize(signal?: AbortSignal): Promise<QueueRead> {
  let r: Response;
  try { r = await apiFetch('/api/inference/queue', { signal, cache: 'no-store' }); } catch { return { kind: 'failed' }; }
  if (r.status === 404 || r.status === 401 || r.status === 403) { await r.body?.cancel?.().catch(() => undefined); return { kind: 'missing' }; }
  if (!r.ok) { await r.body?.cancel?.().catch(() => undefined); return { kind: 'failed' }; }
  let body: unknown;
  try { body = await r.json(); } catch { return { kind: 'failed' }; }
  const size = parseQueueSize(body);
  return size ? { kind: 'size', size } : { kind: 'failed' };
}

// One shared reading for every pill on screen: it starts with the first and stops with the last. It asks about every 3 s while one of this person's chats is streaming or the
// last answer had someone waiting, and once more when the page gets focus; a hidden tab asks nothing; a server without the route (404, or 401/403) ends it for the life of the page.
const INTERVAL_MS = 3000;
let snapshot: QueueSize | null = null;
let subs = 0;
let timer: number | undefined;
let off = false;
let inFlight = false;
let stopStreamWatch: (() => void) | null = null;
const listeners = new Set<() => void>();
const publish = (next: QueueSize | null) => { snapshot = next; listeners.forEach((l) => l()); };

async function look(): Promise<void> {
  window.clearTimeout(timer);
  if (off || subs === 0 || inFlight) return;
  if (document.visibilityState === 'hidden') return;
  inFlight = true;
  try {
    const r = await fetchQueueSize();
    if (subs === 0) return;
    if (r.kind === 'missing') { off = true; publish(null); return; }
    if (r.kind === 'size') publish(r.size);
  } finally {
    inFlight = false;
  }
  if (subs > 0 && !off && (anyChatStreaming() || (snapshot?.waiting ?? 0) > 0)) timer = window.setTimeout(() => { void look(); }, INTERVAL_MS);
}

const onWake = () => { if (document.visibilityState === 'visible') void look(); };
function subscribe(listener: () => void): () => void {
  listeners.add(listener);
  if (++subs === 1) {
    window.addEventListener('focus', onWake);
    document.addEventListener('visibilitychange', onWake);
    stopStreamWatch = subscribeStreaming(() => { void look(); });
    void look();
  }
  return () => {
    listeners.delete(listener);
    if (--subs === 0) {
      window.clearTimeout(timer);
      window.removeEventListener('focus', onWake);
      document.removeEventListener('visibilitychange', onWake);
      stopStreamWatch?.(); stopStreamWatch = null;
    }
  };
}

/** The size of the line for the model, or null when the server does not say. */
export function useQueueSize(): QueueSize | null {
  return useSyncExternalStore(subscribe, () => snapshot, () => null);
}

/** For tests. */
export function resetQueueSize(): void { window.clearTimeout(timer); stopStreamWatch?.(); stopStreamWatch = null; snapshot = null; subs = 0; off = false; inFlight = false; listeners.clear(); }
