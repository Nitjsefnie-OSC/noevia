// "Who answers what": the 9-slot contract, /api/providers/slots (plan 2026-12-03-9slot-autorouter §1).
// Types mirror §1 exactly. Model ids are opaque: nothing here parses, matches or branches on one.
import { apiFetch } from './api';

/** §1.2: the closed slot enum, in the order every GET returns it. */
export const SLOT_IDS = ['system_one', 'retrieval', 'fast_worker', 'code_rag', 'creative', 'sota_local', 'image_gen', 'design_3d', 'cloud_frontier'] as const;
export type SlotId = (typeof SLOT_IDS)[number];

export type SlotResidency = 'resident' | 'on_demand' | 'job_only';
/** Abstract lane ids; which card, link or port a lane is lives only in engine data (shown through `SlotDevice.label`). */
export type SlotLane = 'gpu0' | 'gpu1' | 'both' | 'npu' | 'cpu' | 'cloud';

/** §1.2 allowed residency and device pin per slot, and which slots may name a planner delegate (§1.5 `delegate_invalid`). */
export const SLOT_RULES: Record<SlotId, { residency: readonly SlotResidency[]; devicePin: readonly SlotLane[]; delegate: boolean }> = {
  system_one: { residency: ['resident'], devicePin: ['npu', 'cpu', 'gpu1'], delegate: false },
  retrieval: { residency: ['resident'], devicePin: ['cpu', 'npu', 'gpu1'], delegate: false },
  fast_worker: { residency: ['resident'], devicePin: ['gpu1', 'gpu0'], delegate: false },
  code_rag: { residency: ['resident'], devicePin: ['gpu0', 'gpu1'], delegate: false },
  creative: { residency: ['on_demand'], devicePin: ['gpu0', 'gpu1', 'cloud'], delegate: true },
  sota_local: { residency: ['on_demand'], devicePin: ['both', 'gpu0'], delegate: true },
  image_gen: { residency: ['job_only'], devicePin: ['gpu1', 'gpu0', 'cloud'], delegate: false },
  design_3d: { residency: ['job_only'], devicePin: ['gpu1', 'gpu0', 'cloud'], delegate: false },
  cloud_frontier: { residency: ['on_demand'], devicePin: ['cloud'], delegate: true },
};

/** §1.5 `kind_mismatch`: the provider status `models[].kind` values each slot accepts, as the server checks them (provider-slots `Need::accepts`).
 *  Quick decisions also takes `decision`, the kind of its default model. The server lets either tool slot take an image or a 3D model; the editor
 *  offers each only its own kind. Server metadata only, never names. */
export const SLOT_MODEL_KINDS: Record<SlotId, readonly string[]> = {
  system_one: ['chat', 'vision', 'decision'],
  retrieval: ['embedding', 'reranker'],
  fast_worker: ['chat', 'vision'],
  code_rag: ['chat', 'vision'],
  creative: ['chat', 'vision'],
  sota_local: ['chat', 'vision'],
  image_gen: ['image'],
  design_3d: ['3d'],
  cloud_frontier: ['chat', 'vision'],
};

export interface SlotPolicy {
  residency: SlotResidency;
  devicePin: SlotLane;
  minComplexityThreshold: number;
  minPromptTokens: number;
  idleTtlSeconds: number | null;
  /** Slot names or `cloud:<providerId>`; at most 4, unique, acyclic across slots. */
  overflowOrder: string[];
  plannerDelegateSlot: SlotId | null;
  allowUserOverride: boolean;
  maxSwapWaitMs: number;
}

export type SlotSource = 'stored' | 'seeded' | 'unset';
/** §1.4 problem codes (contract provider-slots v1). `device_conflict` (noevia-rs#890): the slot's resident model shares its card with another
 *  resident slot, so both rows carry it until one moves; it is recomputed on every read and comes with no other field. */
export type SlotProblem = 'provider_missing' | 'provider_disabled' | 'model_missing' | 'device_unavailable' | 'device_conflict' | 'cloud_hold' | 'overflow_unavailable';
/** The problem codes this screen has words for; a newer server may send others (shown as a general line, never as a raw code). */
export const SLOT_PROBLEMS: readonly SlotProblem[] = ['provider_missing', 'provider_disabled', 'model_missing', 'device_unavailable', 'device_conflict', 'cloud_hold', 'overflow_unavailable'];
/** A personal sign-in row (an account's own subscription: the ChatGPT sign-in, or the Claude, Codex or Gemini subscription row): it serves
 *  only the turns its owner starts, so it is never offered for a slot or an overflow (#3977; the server refuses it). */
export const isSignInRow = (p: { kind?: string | null }): boolean => p.kind === 'chatgpt-oauth' || p.kind === 'claude-cli' || p.kind === 'codex-cli' || p.kind === 'gemini-cli';
export const isKnownSlotProblem = (p: string): p is SlotProblem => (SLOT_PROBLEMS as readonly string[]).includes(p);
/** A row's problem list as the server sent it, kept to non-empty strings (the body is untrusted: a missing or odd list reads as none). */
export function slotProblemsOf(row: { problems?: unknown }): string[] {
  return Array.isArray(row.problems) ? [...new Set(row.problems.filter((p): p is string => typeof p === 'string' && p !== ''))] : [];
}

/** §1.4 admin row. */
export interface AdminSlotRow {
  slot: SlotId;
  source: SlotSource;
  enabled: boolean;
  providerId: string | null;
  driver: string | null;
  modelId: string | null;
  modelKnown: boolean | null;
  policy: SlotPolicy;
  problems: SlotProblem[];
}

/** §1.4 member row (redacted). `answeredBy` is null, even with `enabled` true, when the slot's provider is not in this person's view
 *  (another administrator's own provider, or one that was deleted). */
export interface MemberSlotRow {
  slot: SlotId;
  enabled: boolean;
  answeredBy: { kind: 'local' | 'cloud'; label: string } | null;
  modelId: string | null;
  residency: SlotResidency;
}

export interface AdminSlotsView {
  generation: number;
  routingActive: boolean;
  slots: AdminSlotRow[];
}
export interface MemberSlotsView {
  slots: MemberSlotRow[];
}
export type SlotsView = AdminSlotsView | MemberSlotsView;

/** The admin body carries `generation`; the member body never does. */
export function isAdminSlotsView(v: SlotsView): v is AdminSlotsView {
  return typeof (v as AdminSlotsView).generation === 'number';
}

/** §1.5 SlotPatch: any subset; `null` clears providerId/modelId (the slot becomes unset) and nullable policy fields. */
export interface SlotPatch {
  enabled?: boolean;
  providerId?: string | null;
  modelId?: string | null;
  policy?: Partial<SlotPolicy>;
}

/** §1.7 */
export type SlotState = 'resident' | 'loading' | 'idle_unloaded' | 'evicted' | 'job_running' | 'unavailable' | 'unset' | 'cloud';
export interface SlotStatusRow {
  slot: SlotId;
  state: SlotState;
  lane?: SlotLane | 'box' | null;
  since?: number | null;
  lastServedAt?: number | null;
  busyWith?: SlotId | null;
}
export interface SlotDevice {
  lane: SlotLane | 'box';
  /** Measured placement text from engine facts, for example the card and its PCIe link. Shown as given. */
  label: string;
  loadedSlot: SlotId | null;
  vramUsedMiB: number | null;
  vramCapMiB: number | null;
  lease: string | null;
}
/** Admin: every field; member: only `slots[].{slot, state}`. */
export interface SlotsStatus {
  checkedAt?: number;
  slots: SlotStatusRow[];
  devices?: SlotDevice[];
}

/** §1.5 / §1.6 error codes, as contract provider-slots v1 lists them. `invalid_body` (400) is a body the server cannot read; `slots_damaged`
 *  (500) is a stored file it cannot read, which only a confirmed reset of every slot replaces. */
export type SlotErrorCode =
  | 'generation_required' | 'stale_generation' | 'unknown_slot' | 'unknown_provider' | 'provider_disabled' | 'model_missing'
  | 'kind_mismatch' | 'residency_not_allowed' | 'device_not_allowed' | 'device_conflict' | 'device_unavailable' | 'ttl_range'
  | 'threshold_range' | 'overflow_invalid' | 'delegate_invalid' | 'body_too_large' | 'confirm_required' | 'invalid_body' | 'slots_damaged';

/** A refused slots request: the HTTP status plus the contract's `code`, `slot`, `field` and (on 409) the current `generation`. */
export class SlotsRequestError extends Error {
  readonly status: number;
  readonly code?: SlotErrorCode;
  readonly slot?: SlotId;
  readonly field?: string;
  readonly generation?: number;
  constructor(status: number, body: { error?: string; code?: SlotErrorCode; slot?: SlotId; field?: string; generation?: number } | null) {
    super(body?.error || `Request failed (${status})`);
    this.name = 'SlotsRequestError';
    this.status = status;
    this.code = body?.code;
    this.slot = body?.slot;
    this.field = body?.field;
    this.generation = body?.generation;
  }
}

/** True for the 409 `stale_generation`: someone else saved first. Never retried or overwritten automatically. */
export function isStaleGeneration(err: unknown): boolean {
  return err instanceof SlotsRequestError && err.status === 409 && err.code === 'stale_generation';
}

/** True when the stored slots file cannot be read (500 `slots_damaged`): only Reset all puts it right. */
export function isSlotsDamaged(err: unknown): boolean {
  return err instanceof SlotsRequestError && err.code === 'slots_damaged';
}

/** True when the routes are not there (`aiProviders` off answers 404 for every method). */
export function isSlotsMissing(err: unknown): boolean {
  return err instanceof SlotsRequestError && (err.status === 404 || err.status === 405);
}

const BASE = '/api/providers/slots';

async function request<T>(url: string, init: RequestInit = {}): Promise<T> {
  const headers = init.body !== undefined ? { 'Content-Type': 'application/json' } : undefined;
  const res = await apiFetch(url, { ...init, headers });
  let body: unknown = null;
  try { body = await res.json(); } catch { /* empty body */ }
  if (!res.ok) throw new SlotsRequestError(res.status, body as ConstructorParameters<typeof SlotsRequestError>[1]);
  return body as T;
}

/** GET /api/providers/slots (§1.4): admin body or the member's redacted rows. */
export function fetchSlots(): Promise<SlotsView> {
  return request<SlotsView>(BASE);
}

/** PUT /api/providers/slots/{slot} (§1.5, one slot). Answers the full admin body. `force` (`?force=1`) accepts a device pin the engine does
 *  not offer yet (set up ahead of time; it then reads as the `device_unavailable` problem). */
export function saveSlot(slot: SlotId, generation: number, patch: SlotPatch, { force = false }: { force?: boolean } = {}): Promise<AdminSlotsView> {
  return request<AdminSlotsView>(`${BASE}/${encodeURIComponent(slot)}${force ? '?force=1' : ''}`, { method: 'PUT', body: JSON.stringify({ generation, ...patch }) });
}

/** DELETE /api/providers/slots/{slot}?generation=N (§1.6): back to the seed. */
export function resetSlot(slot: SlotId, generation: number): Promise<AdminSlotsView> {
  return request<AdminSlotsView>(`${BASE}/${encodeURIComponent(slot)}?generation=${generation}`, { method: 'DELETE' });
}

/** DELETE /api/providers/slots?generation=N&confirm=all (§1.6): every slot back to its seed; the generation starts again at 0. It is also the
 *  only write a damaged file accepts (any generation). */
export function resetAllSlots(generation: number): Promise<AdminSlotsView> {
  return request<AdminSlotsView>(`${BASE}?generation=${generation}&confirm=all`, { method: 'DELETE' });
}

/** GET /api/providers/slots/status (§1.7). */
export function fetchSlotsStatus(): Promise<SlotsStatus> {
  return request<SlotsStatus>(`${BASE}/status`);
}
