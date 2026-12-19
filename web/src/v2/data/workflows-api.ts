import { apiFetch } from '../../shared/api';

export interface WorkflowItem {
  id: string;
  name: string;
  active: boolean;
  canRun: boolean;
  createdAt: string | null;
  updatedAt: string | null;
  nodesCount: number;
}

export interface WorkflowsListResponse {
  workflows: WorkflowItem[];
  editorUrl: string;
}

export interface WorkflowExecution {
  id: string;
  workflowId: string;
  status: string;
  finished: boolean;
  startedAt: string | null;
  stoppedAt: string | null;
  error: string | null;
}

export interface WorkflowExecutionsResponse {
  executions: WorkflowExecution[];
}

export interface WorkflowToggleResponse {
  id: string;
  name: string;
  active: boolean;
  updatedAt: string | null;
}

export interface WorkflowRunResponse {
  executionId: string | null;
  workflowId: string;
  status: string;
  mode?: string;
}

export class WorkflowsApiError extends Error {
  status: number;
  code?: string;
  editorUrl?: string;

  constructor(message: string, status: number, code?: string, editorUrl?: string) {
    super(message);
    this.name = 'WorkflowsApiError';
    this.status = status;
    this.code = code;
    this.editorUrl = editorUrl;
  }
}

async function workflowsFetch<T>(path: string, init: RequestInit & { json?: unknown } = {}): Promise<T> {
  const { json, headers: initHeaders, ...rest } = init;
  const headers = new Headers(initHeaders);
  let body = rest.body;
  if (json !== undefined) {
    headers.set('Content-Type', 'application/json');
    body = JSON.stringify(json);
  }
  const resp = await apiFetch(path, { ...rest, headers, body });
  const text = await resp.text();
  let parsed: unknown = null;
  if (text) {
    try {
      parsed = JSON.parse(text);
    } catch {
      parsed = null;
    }
  }
  if (!resp.ok) {
    const obj = parsed && typeof parsed === 'object' ? (parsed as Record<string, unknown>) : null;
    const msg = obj && typeof obj.error === 'string' ? obj.error : `HTTP ${resp.status}`;
    const code = obj && typeof obj.code === 'string' ? obj.code : undefined;
    const editorUrl = obj && typeof obj.editorUrl === 'string' ? obj.editorUrl : undefined;
    throw new WorkflowsApiError(msg, resp.status, code, editorUrl);
  }
  return parsed as T;
}

/** Lists workflows from the real n8n integration via GET /api/workflows. */
export async function fetchWorkflows(): Promise<WorkflowsListResponse> {
  const raw = await workflowsFetch<Partial<WorkflowsListResponse>>('/api/workflows');
  const workflows = Array.isArray(raw?.workflows)
    ? raw.workflows.map((w) => ({ ...w, canRun: Boolean(w.canRun) }))
    : [];
  return {
    workflows,
    editorUrl: typeof raw?.editorUrl === 'string' && raw.editorUrl ? raw.editorUrl : '/app/n8n/',
  };
}

/** Lists recent workflow executions via GET /api/workflows/executions. */
export async function fetchWorkflowExecutions(workflowId?: string, limit = 25): Promise<WorkflowExecution[]> {
  const qs = new URLSearchParams();
  qs.set('limit', String(Math.max(1, Math.min(50, Math.round(limit)))));
  if (workflowId) qs.set('workflowId', workflowId);
  const raw = await workflowsFetch<Partial<WorkflowExecutionsResponse>>(`/api/workflows/executions?${qs.toString()}`);
  return Array.isArray(raw?.executions) ? raw.executions : [];
}

/** Toggles a workflow active/inactive via POST /api/workflows/{id}/active. */
export async function setWorkflowActive(id: string, active: boolean): Promise<WorkflowToggleResponse> {
  return workflowsFetch<WorkflowToggleResponse>(`/api/workflows/${encodeURIComponent(id)}/active`, {
    method: 'POST',
    json: { active },
  });
}

/** Triggers a manual workflow run via POST /api/workflows/{id}/run. */
export async function runWorkflow(id: string): Promise<WorkflowRunResponse> {
  return workflowsFetch<WorkflowRunResponse>(`/api/workflows/${encodeURIComponent(id)}/run`, {
    method: 'POST',
    json: {},
  });
}
