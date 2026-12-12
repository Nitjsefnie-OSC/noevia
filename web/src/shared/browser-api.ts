import { apiFetch, postApiJson, readApiJson } from './api';

/** One browser action, in the same vocabulary as `server/browser-executor.cjs`. */
export type BrowserActionType = 'navigate' | 'click' | 'type' | 'select' | 'press' | 'upload'
  | 'submit' | 'extract' | 'screenshot' | 'scroll' | 'hover' | 'wait';
export interface BrowserApproval {
  id: string; action: BrowserActionType | string; reason: string; origin: string;
  element: { tag: string; type: string; role: string; name: string; text: string } | null;
  url: string | null; typed: string | null; file: string | null;
  screenshot?: string; screenshotOmitted?: boolean; screenshotOmissionReason?: string;
}
/** What the server lists for a journal it cannot read (oversized or damaged): an id and nothing else. */
export interface UnreadableBrowserTask { id: string; status: 'unreadable'; approval?: undefined }
export const isUnreadableBrowserTask = (task: { status: string }): task is UnreadableBrowserTask => task.status === 'unreadable';
export interface BrowserTask {
  id: string; status: 'queued' | 'running' | 'waiting_approval' | 'completed' | 'failed' | 'cancelled' | 'interrupted';
  stage: string | null; error: string | null; needsReconcile?: boolean; createdAt: number; updatedAt: number;
  domains: string[]; capabilities: string[]; steps: { id: string; title: string; status: string }[];
  approval: BrowserApproval | null;
  result: unknown;
}
export interface BrowserState {
  capabilities: string[];
  /** False when the server has no egress proxy configured, and also (core#287) while a configured proxy is temporarily unavailable. */
  network: boolean;
  /** Which of the two it is (#2242): 'unconfigured' (an administrator sets it up), 'unavailable' (configured, not answering, often a
   *  restart) or 'ready'. An older server sends none; the panel then words its note for both. */
  networkState?: 'unconfigured' | 'unavailable' | 'ready';
  tasks: (BrowserTask | UnreadableBrowserTask)[];
}
export interface BrowserActionResult {
  status: 'done' | 'blocked' | 'uncertain'; origin: string; reason?: string;
  evidence?: { text?: string; screenshot?: string; screenshotOmitted?: boolean };
}

const base = (projectId: string) => `/api/projects/${encodeURIComponent(projectId)}/browser`;

export const fetchBrowser = (projectId: string) => apiFetch(base(projectId)).then(r => readApiJson<BrowserState>(r));
export const startBrowserTask = (projectId: string, domains: string[]) => postApiJson(base(projectId), { domains }).then(r => readApiJson<{ taskId: string; domains: string[] }>(r));
/** Answers one named approval. A 409 means that card is gone: refresh and show what is waiting now. */
export const decideBrowserTask = (projectId: string, id: string, approvalId: string, decision: 'approve' | 'approve_all' | 'deny') =>
  postApiJson(`${base(projectId)}/${id}/approve`, { decision, approvalId }).then(r => readApiJson<{ ok: true }>(r));
export const cancelBrowserTask = (projectId: string, id: string) => postApiJson(`${base(projectId)}/${id}/cancel`).then(r => readApiJson<BrowserTask>(r));
