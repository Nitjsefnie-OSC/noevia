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
