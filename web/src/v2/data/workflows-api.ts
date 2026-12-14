import { apiFetch } from '../../shared/api';

export interface WorkflowItem {
  id: string;
  name: string;
  active: boolean;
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
}

export class WorkflowsApiError extends Error {
  status: number;

  constructor(message: string, status: number) {
    super(message);
    this.name = 'WorkflowsApiError';
    this.status = status;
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
    const msg =
      parsed && typeof parsed === 'object' && 'error' in parsed && typeof (parsed as { error?: unknown }).error === 'string'
        ? (parsed as { error: string }).error
        : `HTTP ${resp.status}`;
    throw new WorkflowsApiError(msg, resp.status);
  }
  return parsed as T;
}

/** Lists workflows from the real n8n integration via GET /api/workflows. */
export async function fetchWorkflows(): Promise<WorkflowsListResponse> {
  const raw = await workflowsFetch<Partial<WorkflowsListResponse>>('/api/workflows');
  return {
    workflows: Array.isArray(raw?.workflows) ? raw.workflows : [],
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
