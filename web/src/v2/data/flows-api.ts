// Noevia's own workflows (`/api/flows/*`, admin only). The server's sentences are shown as they come.
import { apiFetch } from '../../shared/api';

export type FlowRunState = 'queued' | 'running' | 'succeeded' | 'failed' | 'cancelled' | 'interrupted';
export type FlowStepState = 'running' | 'succeeded' | 'failed' | 'skipped' | 'cancelled';

export interface FlowInput { name: string; label?: string; default?: string }

export interface FlowRun {
  id: string;
  workflowId: string;
  trigger: string;
  state: FlowRunState;
  output: string | null;
  error: string | null;
  createdAt: number;
  endedAt: number | null;
}

export interface Flow {
  id: string;
  name: string;
  description: string;
  enabled: boolean;
  inputs: FlowInput[];
  steps: { id: string; name: string; kind: string }[];
  lastRun: FlowRun | null;
  schedule: { cron: string; timezone: string; nextRunAt: number | null } | null;
  hasHook: boolean;
}

export interface FlowStepRun {
  stepId: string;
  name: string;
  kind: string;
  state: FlowStepState;
  attempts: number;
  startedAt: number | null;
  endedAt: number | null;
  output: string | null;
  error: string | null;
}

export class FlowsApiError extends Error {
  status: number;
  /** Why a request could not be drafted, as a code to word it by. */
  reason?: string;
  constructor(message: string, status: number, reason?: string) {
    super(message);
    this.name = 'FlowsApiError';
    this.status = status;
    this.reason = reason;
  }
}

async function flowsFetch<T>(path: string, method = 'GET', json?: unknown, signal?: AbortSignal): Promise<T> {
  const init: RequestInit = { method, signal };
  if (json !== undefined) {
    init.headers = { 'Content-Type': 'application/json' };
    init.body = JSON.stringify(json);
  }
  const resp = await apiFetch(path, init);
  const body = (await resp.json().catch(() => null)) as (T & { error?: unknown; reason?: unknown }) | null;
  if (!resp.ok) {
    const reason = typeof body?.reason === 'string' ? body.reason : undefined;
    throw new FlowsApiError(typeof body?.error === 'string' ? body.error : `HTTP ${resp.status}`, resp.status, reason);
  }
  return body as T;
}

const one = (id: string) => `/api/flows/${encodeURIComponent(id)}`;
const oneRun = (id: string) => `/api/flows/runs/${encodeURIComponent(id)}`;

export async function listFlows(): Promise<Flow[]> {
  const body = await flowsFetch<{ flows?: Flow[] }>('/api/flows');
  return Array.isArray(body?.flows) ? body.flows : [];
}

export async function listFlowRuns(flowId: string | null): Promise<FlowRun[]> {
  const qs = new URLSearchParams({ limit: '25' });
  if (flowId) qs.set('flowId', flowId);
  const body = await flowsFetch<{ runs?: FlowRun[] }>(`/api/flows/runs?${qs.toString()}`);
  return Array.isArray(body?.runs) ? body.runs : [];
}

export async function readFlowRun(runId: string): Promise<{ run: FlowRun; steps: FlowStepRun[] }> {
  return flowsFetch(oneRun(runId));
}

export async function readFlowDefinition(id: string): Promise<unknown> {
  return (await flowsFetch<{ definition: unknown }>(one(id))).definition;
}

/**
 * Has the server check a definition and say everywhere it sends. Its digest is what a save must carry.
 * An edit names the workflow it is for (`id`); the review is then of that workflow and the timetable it has.
 */
export async function reviewFlow(definition: unknown, schedule?: FlowTimetable | null, id?: string | null): Promise<FlowDraft> {
  return flowsFetch('/api/flows/review', 'POST', { definition, schedule: schedule ?? undefined, id: id ?? undefined });
}

/** Saves what was reviewed, timetable and all. The server refuses anything else. */
export async function createFlow(reviewed: Pick<FlowDraft, 'definition' | 'schedule' | 'digest'>): Promise<string> {
  const { definition, schedule, digest } = reviewed;
  return (await flowsFetch<{ id: string }>('/api/flows', 'POST', { definition, schedule: schedule ?? undefined, digest })).id;
}

export async function saveFlow(id: string, reviewed: Pick<FlowDraft, 'definition' | 'digest'>): Promise<void> {
  await flowsFetch(one(id), 'PUT', { definition: reviewed.definition, digest: reviewed.digest });
}

export async function deleteFlow(id: string): Promise<void> {
  await flowsFetch(one(id), 'DELETE');
}

export async function runFlow(id: string, input: Record<string, string>): Promise<string> {
  const timezone = Intl.DateTimeFormat().resolvedOptions().timeZone;
  return (await flowsFetch<{ runId: string }>(`${one(id)}/run`, 'POST', { input, timezone })).runId;
}

/** True when the timetable could not be kept and was removed. */
export async function setFlowEnabled(id: string, enabled: boolean): Promise<boolean> {
  return (await flowsFetch<{ scheduleRemoved?: boolean }>(`${one(id)}/enabled`, 'POST', { enabled })).scheduleRemoved === true;
}

/** `cron: null` removes the timetable. */
export async function setFlowSchedule(id: string, cron: string | null, timezone: string): Promise<void> {
  await flowsFetch(`${one(id)}/schedule`, 'PUT', { cron, timezone });
}

/** A new secret for the workflow's web address. It is only ever returned here. */
export async function createFlowHook(id: string): Promise<{ secret: string; path: string }> {
  return flowsFetch(`${one(id)}/hook`, 'POST', {});
}

export async function removeFlowHook(id: string): Promise<void> {
  await flowsFetch(`${one(id)}/hook`, 'DELETE');
}

export async function cancelFlowRun(runId: string): Promise<void> {
  await flowsFetch(`${oneRun(runId)}/cancel`, 'POST', {});
}

export interface FlowStepDefinition {
  id: string;
  name: string;
  kind: string;
  prompt?: string;
  title?: string;
  method?: 'GET' | 'POST';
  url?: string;
  op?: string;
  when?: { step: string; is: boolean };
}

export interface FlowDefinition {
  name: string;
  description?: string;
  inputs?: FlowInput[];
  steps: FlowStepDefinition[];
}

export type FlowSent = { kind: 'input' | 'step'; name: string } | { kind: 'today' };

/** One web request the workflow can make, as the server reads it from the definition. */
export interface FlowOutbound {
  step: string;
  name: string;
  method: 'GET' | 'POST';
  url: string;
  body: string;
  destination: { kind: 'host'; host: string } | { kind: 'input'; name: string; label: string; default: string } | { kind: 'decided' };
  sends: FlowSent[];
  /** The address holds what looks like a key or password. */
  secret?: boolean;
  /** Set when the address was taken out of the draft for the person to add. */
  blocked: { why: 'unnamed' | 'placeholder' | 'private' | 'missing' | 'number'; address: string; required: boolean } | null;
}

export interface FlowTimetable { cron: string; timezone: string }

export interface FlowDraft {
  definition: FlowDefinition;
  schedule: (FlowTimetable & { nextRunAt: number }) | null;
  /** Ties a save to what the server showed. */
  digest: string;
  outbound: FlowOutbound[];
  /** The model proposed a timetable the person's words did not ask for. */
  timeDropped?: boolean;
}

export interface FlowDryStep {
  stepId: string;
  name: string;
  kind: string;
  state: FlowStepState;
  error: string | null;
  output?: string | null;
  /** A web request that was only described. */
  request?: { method: string; url: string; body: string };
  /** Built from a web answer the dry run did not fetch. */
  needsWeb?: boolean;
}

export interface FlowDryRun { state: FlowRunState; error: string | null; steps: FlowDryStep[] }

/** The local model writes a workflow from plain words. Nothing is saved. */
export async function draftFlow(description: string, timezone: string, signal?: AbortSignal): Promise<FlowDraft> {
  return flowsFetch('/api/flows/draft', 'POST', { description, timezone }, signal);
}

/** Tries a definition: nothing is sent, posted or kept. */
export async function dryRunFlow(definition: unknown, input: Record<string, string>, timezone: string, signal?: AbortSignal): Promise<FlowDryRun> {
  return flowsFetch('/api/flows/dry-run', 'POST', { definition, input, timezone }, signal);
}
