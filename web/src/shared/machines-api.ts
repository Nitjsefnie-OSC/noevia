// #1638: Settings → Inference machines (GET/POST /api/models/machines, administrators only). Kept React-free.
import { apiFetch } from './api';

export type MachineServiceId = 'chatFast' | 'chatSmart' | 'chatCode' | 'chatCreative' | 'vision' | 'decision' | 'sensitivity' | 'embedding' | 'reranker' | 'ocr' | 'documents';
/** How a service moves: 'runtime' at once, 'chat' at once with the model the machine serves (#1840), 'reindex' through the
 *  embedding re-index, 'local' stays here (servers before #1840), 'deployment' set by the deployment. */
export type MachineServiceMode = 'runtime' | 'chat' | 'reindex' | 'local' | 'deployment';
export type HealthState = 'up' | 'down' | 'unreachable' | 'unknown';
export type MachineHealthState = 'up' | 'down' | 'unreachable' | 'idle';

export interface Machine {
  id: string;
  builtIn?: boolean;
  /** S1-BE: 'server' for the web app host, 'engine' for inference hosts. */
  kind?: 'server' | 'engine';
  /** S1-BE: true on the active inference engine host (standalone 'engine' or merged added record). */
  engineHost?: boolean;
  /** S1-BE: model-loader self-reported hostname when available. */
  hostname?: string | null;
  /** Real machine name when reported by the server; may be null on older servers for the built-in entry. */
  name: string | null;
  address: string | null;
  /** S1-BE: optional host identifier or roles (e.g. 'web', 'engine'). */
  host?: string | null;
  roles?: string[];
  /** S4a: the server sends `enabled: false` only for a machine the administrator switched off; absent means on. */
  enabled?: boolean;
  /** The name did not resolve when it was saved. */
  unresolved?: boolean;
  services: MachineServiceId[];
}
export interface MachineService {
  id: MachineServiceId;
  mode: MachineServiceMode;
  /** 'local', a machine id, or 'other' (embeddings at an address no machine has). */
  machine: string;
  /** S1-BE: resolved host id ('web' | machine id) and URL host so the UI never guesses. */
  host?: string | null;
  where?: string | null;
  port?: number;
  protocol?: 'tei' | 'llamacpp';
  /** #1840: a chat role on a machine names the model that machine serves. */
  model?: string;
  /** #1851: the machine's address changed and the server there no longer lists `model`; choose the model again. */
  needsConfirm?: boolean;
  /** OCR and Docling only: whether the deployment has switched the worker on. False: nothing to move (#1847). */
  enabled?: boolean;
  /** Where it reaches now (administrators only). */
  url?: string | null;
}
/** #1854: what a chat role's machine measured for its model (its own /props); null where the server did not say. */
/** #1880: an administrator-started measurement of a role's model on its machine (kept per machine + served model). */
export interface MachineTuneResult {
  machineId: string; model: string; measuredAt: string; contextTokens: number | null;
  decode: { tokensPerSecond: number | null; workloads: { id: string; tokensPerSecond: number | null; source: 'server' | 'wall' }[] };
  prefill: { tokens: number; tokensPerSecond: number | null; source: 'server' | 'wall' }[];
  speculative: { measured: boolean; drafted: number; accepted: number; acceptance: number | null };
  recommendations: { key: 'contextTokens' | 'speculative'; value: number | string; flag: string; reason: string; fillSeconds?: number; acceptance?: number }[];
}
export type MachineTuneState = 'running' | 'done' | 'aborted' | 'interrupted' | 'failed';
export interface MachineTuneStatus {
  id: string;
  service: MachineServiceId;
  machine: { id: string; name: string };
  model: string;
  state: MachineTuneState;
  step: string | null;
  stepIndex: number;
  steps: number;
  startedAt: string;
  finishedAt?: string;
  code?: string;
}
export interface MachineMeasured { contextTokens: number | null; thinking: boolean | null; vision: boolean | null; /** Engine-only measurements never taken on a machine. */ notMeasured?: string[]; /** #1880 */ tune?: MachineTuneResult }
export interface MachinesHealth { services: Partial<Record<MachineServiceId | 'engine', { state: HealthState; reason?: string }>>; machines: Record<string, MachineHealthState>; /** #1856: why a machine is not healthy (its worst service's reason). */ reasons?: Record<string, string>; /** #1861: the service behind that reason ('engine' = this machine's own engine). */ failing?: Record<string, string>; /** #1854: per chat role on a machine that answers. */ measured?: Partial<Record<MachineServiceId, MachineMeasured>> }
export interface MachinesView { machines: Machine[]; services: MachineService[]; health?: MachinesHealth }
export interface EmbeddingTarget { baseUrl: string; model: string; profile: string }

export const MACHINES_PATH = '/api/models/machines';

/** A refused change: `code` is the server's id; `target` comes with 'reindexRequired'. */
export class MachineError extends Error {
  constructor(message: string, readonly status: number, readonly code?: string, readonly target?: EmbeddingTarget) { super(message); }
}

function shape(v: Partial<MachinesView> | null | undefined): MachinesView {
  return {
    machines: Array.isArray(v?.machines) ? v!.machines : [],
    services: Array.isArray(v?.services) ? v!.services : [],
    ...(v?.health && typeof v.health === 'object' ? { health: v.health } : {}),
  };
}

export async function fetchMachines({ health = false }: { health?: boolean } = {}): Promise<MachinesView> {
  const r = await apiFetch(health ? `${MACHINES_PATH}?health=1` : MACHINES_PATH);
  const v = await r.json().catch(() => null) as (MachinesView & { error?: string }) | null;
  if (!r.ok) throw new MachineError(v?.error || `HTTP ${r.status}`, r.status);
  return shape(v);
}

export type MachineAction =
  | { action: 'add'; name: string; address: string }
  | { action: 'update'; id: string; name?: string; address?: string }
  | { action: 'remove'; id: string }
  | { action: 'enable'; id: string; enabled: boolean }
  | { action: 'assign'; service: MachineServiceId; machine: string; port?: number; protocol?: 'tei' | 'llamacpp'; model?: string };

export async function machineAction(body: MachineAction): Promise<MachinesView> {
  const r = await apiFetch(MACHINES_PATH, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) });
  const v = await r.json().catch(() => null) as (MachinesView & { error?: string; code?: string; target?: EmbeddingTarget }) | null;
  if (!r.ok) throw new MachineError(v?.error || `HTTP ${r.status}`, r.status, v?.code, v?.target);
  return shape(v);
}

/** Models an OpenAI-compatible server on `machineId:port` currently serves (GET /api/models/machines?models=&port=). */
export async function fetchMachineModels(machineId: string, port: number): Promise<string[]> {
  const q = new URLSearchParams({ models: machineId, port: String(port) });
  const r = await apiFetch(`${MACHINES_PATH}?${q.toString()}`);
  const v = await r.json().catch(() => null) as { models?: unknown; error?: string; code?: string } | null;
  if (!r.ok) throw new MachineError(v?.error || `HTTP ${r.status}`, r.status, v?.code);
  return Array.isArray(v?.models) ? v.models.filter((m): m is string => typeof m === 'string' && m.length > 0) : [];
}

function shapeTune(raw: unknown): MachineTuneStatus | null {
  if (!raw || typeof raw !== 'object') return null;
  const o = raw as Record<string, unknown>;
  const id = typeof o.id === 'string' ? o.id : '';
  const service = typeof o.service === 'string' ? (o.service as MachineServiceId) : null;
  const state = typeof o.state === 'string' ? (o.state as MachineTuneState) : null;
  const m = o.machine && typeof o.machine === 'object' ? (o.machine as Record<string, unknown>) : null;
  if (!id || !service || !state || !m) return null;
  return {
    id,
    service,
    machine: { id: String(m.id ?? ''), name: String(m.name ?? m.id ?? '') },
    model: typeof o.model === 'string' ? o.model : '',
    state,
    step: typeof o.step === 'string' ? o.step : null,
    stepIndex: typeof o.stepIndex === 'number' ? o.stepIndex : 0,
    steps: typeof o.steps === 'number' ? o.steps : 0,
    startedAt: typeof o.startedAt === 'string' ? o.startedAt : '',
    ...(typeof o.finishedAt === 'string' ? { finishedAt: o.finishedAt } : {}),
    ...(typeof o.code === 'string' ? { code: o.code } : {}),
  };
}

/** Current or latest remote-machine speed measurement (GET /api/models/machines?tune=1). */
export async function fetchMachineTune(): Promise<MachineTuneStatus | null> {
  const r = await apiFetch(`${MACHINES_PATH}?tune=1`);
  const v = await r.json().catch(() => null) as { tune?: unknown; error?: string; code?: string } | null;
  if (!r.ok) throw new MachineError(v?.error || `HTTP ${r.status}`, r.status, v?.code);
  return shapeTune(v?.tune);
}

/** Start a confirmed speed measurement of a chat/vision role assigned to a remote machine (POST action:'tune'). */
export async function startMachineTune(service: MachineServiceId): Promise<MachineTuneStatus> {
  const r = await apiFetch(MACHINES_PATH, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ action: 'tune', service, confirm: true }),
  });
  const v = await r.json().catch(() => null) as { tune?: unknown; error?: string; code?: string } | null;
  if (!r.ok) throw new MachineError(v?.error || `HTTP ${r.status}`, r.status, v?.code);
  const tune = shapeTune(v?.tune);
  if (!tune) throw new MachineError('Unexpected tune reply', 502);
  return tune;
}

/** Stop the active remote-machine speed measurement (POST action:'tuneAbort'). */
export async function abortMachineTune(): Promise<MachineTuneStatus | null> {
  const r = await apiFetch(MACHINES_PATH, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ action: 'tuneAbort' }),
  });
  const v = await r.json().catch(() => null) as { tune?: unknown; error?: string; code?: string } | null;
  if (!r.ok) throw new MachineError(v?.error || `HTTP ${r.status}`, r.status, v?.code);
  return shapeTune(v?.tune);
}
