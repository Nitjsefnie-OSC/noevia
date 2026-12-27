import { apiFetch, postApiJson, readApiJson } from '../api';
import { cached } from '../request-cache';
import { announceCodeTaskAnswer, type ActiveTask } from './active-tasks';

/** noevia's own action classes, as `server/code-actions.cjs` names them. */
export type CodeAction = 'read_repository' | 'edit_file' | 'execute_command' | 'install_dependency'
  | 'network' | 'delete' | 'git_push' | 'open_browser' | 'external_account' | 'none'
  /** The final card of a Planner-reviewed task (#519): accept the change. Never an agent's action. */
  | 'review_change'
  /** The optional plan card of a pipeline task (#705): approve the Planner's plan before any code runs. */
  | 'approve_plan';

/** The Planner's verdict on a finished change (#519), as `server/code-review-verdict.cjs` bounds it. */
export interface CodeReview {
  status: 'pending' | 'completed' | 'failed';
  /** 'astra': an approval card recorded before the 2026-09-29 role rename. */
  reviewer: 'planner' | 'astra'; baseSha: string | null; headSha: string | null;
  verdict?: 'approve' | 'request_changes'; summary?: string;
  findings?: { severity: 'blocker' | 'major' | 'minor' | 'note'; file?: string; message: string }[];
  corrected?: boolean; code?: string; reason?: string; files?: number | null;
}

export interface CodeCallChange { path: string | null; oldText: string | null; newText: string | null; oldCut: boolean; newCut: boolean }

export interface CodeApproval {
  id: string; action: CodeAction; title: string; kind: string; command: string; paths: string[];
  /** The assistant's program has ended while the question waits; his answer starts it again (noevia#4711). */
  asleep?: boolean;
  reason: string; arguments: unknown; diff: { path: string; oldText: string | null; newText: string | null } | null;
  /** Every change of the call, in order, and how many the call holds (noevia#4626). All is here exactly when the numbers agree and nothing is cut. `oldText` null: the
   *  agent gave no old text, for a new file or for one that is written over; which, nobody says. A block that cannot be shown has no path and is cut on both sides. Neither field: a server from before them. */
  changes?: CodeCallChange[];
  changesTotal?: number;
  /** The task's working folder as the assistant sees it, and for each path of the question whether the server's own check finds it inside (false also for a link it can't follow; null: it can't say).
   *  Neither field: a server from before them, and no path is shortened. */
  workspace?: string | null;
  placed?: { path: string; inside: boolean | null }[];
  /** What the assistant wrote beside a command. */
  notes?: { text: string; cut: boolean }[];
  /** Only on a `review_change` card: the verdict, or why there is none. */
  review?: CodeReview | null;
  /** Only on a pipeline task's accept card (#705/#706). */
  verdict?: { verdict?: 'approve' | 'request_changes'; summary?: string; findings?: number } | null;
  audit?: { overall: 'complete' | 'incomplete'; checks: { name: string; status: PipelineCheckStatus }[]; writeUp: { completeness?: string; summary?: string } | null } | null;
  evidence?: { revision: number; headSha: string | null; planHash: string | null; tests: PipelineTests | null; completeness: { reportHash: string } | null } | null;
  /** Null: accept only, nothing is merged. */
  merge?: { into: string; from: string; to: string } | null;
  /** Why an enabled merge is not offered on this card (`audit_incomplete`, `checked_out`, `base_moved`, …). */
  mergeWithheld?: { code: string; reason: string } | null;
  /** On an `approve_plan` card. */
  plan?: unknown;
}

export type PipelineLifecycle = 'planned' | 'implementing' | 'verifying' | 'reviewing' | 'changes_requested' | 'merged' | 'blocked';
export type PipelineCheckStatus = 'pass' | 'fail' | 'unknown';
/** The verifier's measured report. `tail` is untrusted command output: render it as text only. */
export interface PipelineTests {
  passed: boolean; exitCode: number | null; signal: string | null; timedOut: boolean; headSha: string | null;
  durationMs: number | null; tail: string; truncated: boolean;
}
export interface PipelineEvidence {
  revision: number; headSha: string | null; baseSha: string | null; planHash: string | null;
  tests: PipelineTests | null;
  review: { verdict: 'approve' | 'request_changes'; summary?: string; findings?: { severity: string; file?: string; message: string }[]; headSha?: string | null } | null;
  completeness: { reportHash: string } | null;
}
export interface PipelineAudit {
  revision: number; headSha: string | null; overall: 'complete' | 'incomplete';
  checks: { name: string; status: PipelineCheckStatus; detail?: string }[]; evidence?: unknown;
  writeUp: { completeness?: string; summary?: string; evidence?: { source: string; note: string }[]; gaps?: string[] } | null;
}
/** Present only on a pipeline task (`codePipeline`); any other task's view has none of these. */
export interface PipelineView {
  maxLoops: number; merge: boolean;
  plan: { revision: number; planHash: string; plan: { goal?: string; steps?: { n?: number; do?: string; done_when?: string }[]; constraints?: unknown } | null } | null;
  evidence: PipelineEvidence[]; audit: PipelineAudit | null;
}
export interface PipelineStageMove { from: PipelineLifecycle | null; to: PipelineLifecycle; revision: number; reason?: string; reportHash?: string; at: number }
/** What the server lists for a journal it cannot read (oversized or damaged): an id and nothing else. */
export interface UnreadableTask { status: 'unreadable'; id: string; approval?: undefined }
export const isUnreadableTask = (task: { status: string }): task is UnreadableTask => task.status === 'unreadable';
export interface CodeTask {
  id: string; status: 'queued' | 'running' | 'waiting_approval' | 'completed' | 'failed' | 'cancelled' | 'interrupted';
  stage: string | null; error: string | null; needsReconcile?: boolean; createdAt: number; updatedAt: number;
  task: string | null; branch: string | null;
  /** Whether this task keeps the project's next one from starting, from a server that says it: a question whose program is stopped holds nothing (noevia#4711). */
  holds?: boolean;
  /** The folder it works in, from a server that says it. */
  folder?: { id: string; name: string } | null;
  capabilities: CodeAction[]; steps: { id: string; title: string; status: string }[];
  /** Latest plan event reported by the harness; entries have no completion state. */
  plan: { status: 'proposed' | 'edited' | 'skipped'; subQuestions: string[]; truncated: boolean } | null;
  /** Bounded visible ACP assistant text; it may be partial when the task stops. */
  assistantOutput: { text: string; truncated: boolean } | null;
  approval: CodeApproval | null;
  /** What the harness reported about the run — and, in `limitations`, what it did not. */
  meta: {
    harness: string | null; harnessVersion: string | null; protocolVersion: number | null;
    usage: { input: number | null; output: number | null; total: number | null } | null;
    /** How full the model's window got — not the same thing as tokens spent. */
    context: { used: number; size: number; percent: number } | null;
    commands: number; failedCommands: number; messageChunks: number; limitations: string[];
  } | null;
  identityHash: string | null;
  lifecycle?: PipelineLifecycle | null;
  revision?: { n: number; headSha: string | null; planHash: string | null; at: number } | null;
  stages?: PipelineStageMove[];
  pipeline?: PipelineView;
  /** Present only on a task that was reviewed (features.plannerReview). */
  review?: CodeReview;
  result: { stopReason?: string; branch?: string; tools?: number; approvals?: number; allowed?: number; refused?: number; denied?: number;
    network?: NetworkActivity;
    /** A pipeline task's own outcome (code-pipeline.cjs): `accepted` is the person's answer on its Accept card. */
    pipeline?: boolean; accepted?: boolean; decision?: string;
    /** Its work is in the folder: the branch the next task starts from was moved to it. */
    merged?: boolean;
    review?: { reviewed: boolean; verdict: 'approve' | 'request_changes' | null; accepted: boolean; decision: string; headSha: string | null } } | null;
}
export interface Harness { id: string; label: string; version: string | null }
export interface PreparationMode { id: string; label: string; available: boolean; reason: string }
export interface CodeState {
  repositories: { id: string }[]; capabilities: CodeAction[]; defaultCapabilities: CodeAction[];
  harnesses: Harness[]; promptPreparation: PreparationMode[]; sandboxed: boolean;
  /** False when the server has no egress proxy: a task can then have no network at all. */
  network?: boolean;
  /** Why there is no network (#2242): 'unconfigured', 'unavailable' (the proxy is configured but not answering) or 'ready'. Older servers send none. */
  networkState?: 'unconfigured' | 'unavailable' | 'ready';
  tasks: (CodeTask | UnreadableTask)[];
}
/** The id of the Planner preparation (core `PLANNER_PREPARATION`): the one start that can ask for a plan card. */
export const PLANNER_PREPARATION = 'planner';
export interface StartTask {
  repository: string; prompt: string; capabilities: CodeAction[]; domains: string[];
  harness?: string; promptPreparation?: string;
  /** The Planner preparation only: stop at the plan card for the person's answer before any code runs (#2643). */
  approvePlan?: boolean;
}

const base = (projectId: string) => `/api/projects/${encodeURIComponent(projectId)}/code`;
/** Hiding a button is cosmetic; the server's 403 is the control. This is the second line: start, approve and cancel are never sent for an account
 *  that is not an administrator (a member can read a project's Code tab, nothing more). Off until the signed-in account says it is one. */
let mayAct = false;
export const setCodeActor = (isAdmin: boolean) => { mayAct = isAdmin; };
const NOT_ADMIN = 'Only an administrator can start or answer tasks.';
const act = (url: string, body?: unknown) => (mayAct ? postApiJson(url, body) : Promise.reject(Object.assign(new Error(NOT_ADMIN), { status: 403 })));

export const fetchCode = (projectId: string) => apiFetch(base(projectId)).then(r => readApiJson<CodeState>(r));
/** #458: `useCodeAccess` mounts once from `CodingWorkspace` and once from `Sidebar` on the same
 *  `/code` load, each independently calling `fetchCode(projectId)` to answer the same yes/no
 *  question for the same id — doubling every request in the probe sequence #450 already
 *  documented. `cached()` (request-cache.ts, the same mechanism #425 gave
 *  fetchProfile/fetchFeatureFlags) shares one in-flight/settled probe per project id between
 *  them, so `/code` makes exactly one `/api/projects/<id>/code` request per id, not two.
 *  `fetchCode` itself stays uncached: `CodePanel`'s own polling of task status needs a fresh
 *  answer every call, not a briefly-stale one. */
export const fetchCodeAccess = (projectId: string) => cached(`noevia:code-access:${projectId}`, () => fetchCode(projectId));
/** One row of the Code list: a row of `/api/code/active`, of a finished task too. */
export type CodeTaskRow = Omit<ActiveTask, 'status'> & { status: CodeTask['status'] } & Pick<CodeTask, 'folder'>;
export interface CodeTaskList { tasks: CodeTaskRow[]; total: number }
/** Every own project's code tasks, finished ones too. A server from before this route answers 404. */
export const fetchCodeTasks = async (): Promise<CodeTaskList> => {
  const body = await readApiJson<Partial<CodeTaskList> | null>(await apiFetch('/api/code/tasks'));
  if (!body || !Array.isArray(body.tasks)) throw new Error('Task list unavailable');
  const tasks = body.tasks.filter((x) => x && typeof x.id === 'string' && typeof x.projectId === 'string' && typeof x.status === 'string');
  return { tasks, total: typeof body.total === 'number' ? body.total : tasks.length };
};
/** What a stopped task changed. `available: false` carries why, as a code. */
export type CodeChanges = { available: false; code: string }
  | { available: true; baseSha: string | null; headSha: string | null; files: { path: string; patch: string; truncated: boolean }[]; truncated: boolean };
export const fetchChanges = async (projectId: string, id: string): Promise<CodeChanges> => {
  const body = await readApiJson<CodeChanges | null>(await apiFetch(`${base(projectId)}/${id}/changes`));
  if (body?.available === false) return { available: false, code: String(body.code) };
  if (body?.available !== true || !Array.isArray(body.files)) throw new Error('Changes unavailable');
  return body;
};
export const startTask = (projectId: string, body: StartTask) => act(base(projectId), body).then(r => readApiJson<{ taskId: string; branch: string }>(r));
export const fetchTask = (projectId: string, id: string) => apiFetch(`${base(projectId)}/${id}`).then(r => readApiJson<CodeTask | UnreadableTask>(r));
/** Both answers tell the header banner and the sidebar list at once (#2599), so they stop showing the task as waiting. */
export const cancelTask = (projectId: string, id: string) => act(`${base(projectId)}/${id}/cancel`).then(r => readApiJson<CodeTask>(r)).then(task => { announceCodeTaskAnswer({ taskId: id, answer: 'cancel' }); return task; });
/** Answers one named approval. A 409 means that card is gone: refresh and show what is waiting now. */
export const decideTask = (projectId: string, id: string, approvalId: string, decision: 'approve' | 'approve_all' | 'deny') =>
  act(`${base(projectId)}/${id}/approve`, { decision, approvalId }).then(r => readApiJson<{ ok: true }>(r)).then(done => { announceCodeTaskAnswer({ taskId: id, answer: decision }); return done; });

/** What a networked task reached through the egress proxy, and what it was refused, by host. */
export type NetworkActivity = {
  allowed: number; refused: number;
  hosts: { host: string; allowed: number; refused: number; reason: string | null }[];
};
