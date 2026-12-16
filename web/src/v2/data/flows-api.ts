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
  constructor(message: string, status: number) {
    super(message);
    this.name = 'FlowsApiError';
    this.status = status;
  }
}

async function flowsFetch<T>(path: string, method = 'GET', json?: unknown): Promise<T> {
  const init: RequestInit = { method };
  if (json !== undefined) {
    init.headers = { 'Content-Type': 'application/json' };
    init.body = JSON.stringify(json);
  }
  const resp = await apiFetch(path, init);
  const body = (await resp.json().catch(() => null)) as (T & { error?: unknown }) | null;
  if (!resp.ok) throw new FlowsApiError(typeof body?.error === 'string' ? body.error : `HTTP ${resp.status}`, resp.status);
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

export async function createFlow(definition: unknown): Promise<void> {
  await flowsFetch('/api/flows', 'POST', { definition });
}

export async function saveFlow(id: string, definition: unknown): Promise<void> {
  await flowsFetch(one(id), 'PUT', { definition });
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
