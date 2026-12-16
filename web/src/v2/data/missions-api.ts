import { apiFetch } from '../../shared/api';

// Missions and tools: what agents built, fixed or undid in their sandbox tool folders, and one-click undo.
//
// CONTRACT for the backend lane (the sandbox auto-git). Same origin, for an administrator's signed-in browser session only; a member or a
// device token gets 404 and /api/features does not list the switch for them. Behind the `agentMissions` switch: while it is off every
// route below answers 404. Times are epoch ms, every `sha` is the full 40
// lower-case hex characters, `tool` is the folder name (^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$), a letter `id` matches ^[A-Za-z0-9._-]{1,128}$.
//
//   GET  /api/missions/letters?cursor=<next>&limit=30 -> { letters: MissionLetter[], next: string | null }      newest first; cursor is opaque
//   GET  /api/missions/tools                          -> { tools: MissionTool[] }
//   GET  /api/missions/tools/{tool}/commits?before=<sha>&limit=30
//                                                     -> { tool, head, lastGood, commits: ToolCommit[], next: sha | null }   newest first
//   GET  /api/missions/tools/{tool}/commits/{sha}     -> { sha, files: CommitFile[] }                            patch = unified diff, at most 64 KiB
//   POST /api/missions/tools/{tool}/revert  { sha, expectHead, key }
//                                                     -> { head, revertSha }   a NEW commit that undoes `sha`; history is never rewritten
//   POST /api/missions/letters/{id}/reply   { text, key }
//                                                     -> 202 { delivered: 'steered' | 'task', runId }
//
// REPLY. The server delivers it; the client has no queue of its own. If the run that wrote the letter is still active and can be
// steered, the text steers it (`steered`). Otherwise the server starts a follow-up task (approval `ask`, the letter's tool and summary
// as context) and answers `task` with the new run's id. A letter says `canReply: false` when the server can do neither.
//
// REVERT. `expectHead` is compared and the commit written under one per-tool lock. An empty revert answers already_reverted; a merge
// commit and the first commit are `revertable: false`. A commit that was undone names the undo in `revertedBy`.
//
// KEYS. `key` (8-128 of [A-Za-z0-9._-]) makes both POSTs safe to retry: a key that already succeeded returns that same answer and does
// nothing again. A failed attempt is not remembered. A key sent again for another thing is 400 key_reused; a reply whose earlier try
// ended unknown is 409 reply_pending.
//
// ERRORS are { error: <sentence>, code: <machine> } like the agents routes. 400 bad_request (an oversize body too) | key_reused;
// 404 not_found (another account's tool or letter too); 409 head_moved | revert_conflict | already_reverted | tool_busy (the agent is
// writing, or the tree is dirty) | not_revertable | not_repliable | reply_pending, and for a follow-up task busy (one run at a time) |
// paused | cap; 503 unavailable (also when the history service cannot be reached). 401 and 403 (CSRF) are the platform's own answers,
// without a code. These routes send no 429.
//
// SERVER SAFETY. The agent writes these folders, so the backend does not trust them: git metadata lives outside the agent-writable
// tree; hooks, fsmonitor, filters, textconv and external diff are off; symlinks and paths that leave the account's folder are refused.
// Revert and reply need the signed-in browser session (session cookie + CSRF), never an agent's own credential or an API key.
// Caps: 100 tools per account, 200 files per commit, 500 characters for a summary or commit message, 2048 for a reply.

export type MissionVerb = 'built' | 'changed' | 'repaired' | 'reverted' | 'failed';
export interface MissionReply { delivered: 'steered' | 'task'; runId: string }
export interface MissionLetter {
  id: string;
  at: number;
  /** The agent's display name. */
  agent: string;
  tool: string;
  verb: MissionVerb;
  /** One short line in plain words. */
  summary: string;
  /** The commit the letter is about; null when nothing was committed. */
  sha: string | null;
  /** Whether the server can deliver an answer to this letter. */
  canReply: boolean;
}
export interface MissionTool { name: string; agent: string; head: string; lastGood: string | null; updatedAt: number }
export interface ToolCommit {
  sha: string;
  at: number;
  author: string;
  message: string;
  /** The result of the tool's self-test at this commit. */
  test: 'pass' | 'fail' | 'none';
  /** How many files the commit changed. */
  files: number;
  /** The commit this one undid, if it is an undo. */
  reverts: string | null;
  /** False for a commit that cannot be undone on its own (the first one, a merge). */
  revertable: boolean;
  /** The later commit that undid this one, if any. */
  revertedBy: string | null;
}
export interface ToolHistory { tool: string; head: string; lastGood: string | null; commits: ToolCommit[]; next: string | null }
export interface CommitFile {
  path: string;
  status: 'added' | 'modified' | 'deleted';
  additions: number;
  deletions: number;
  /** Null for a binary file. */
  patch: string | null;
  truncated: boolean;
}

export class MissionsApiError extends Error {
  readonly status: number;
  readonly code: string;

  constructor(status: number, code: string) {
    super(code);
    this.name = 'MissionsApiError';
    this.status = status;
    this.code = code;
  }
}

export const isToolName = (v: unknown): v is string => typeof v === 'string' && /^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$/.test(v);
export const isSha = (v: unknown): v is string => typeof v === 'string' && /^[0-9a-f]{40}$/.test(v);
export const shortSha = (sha: string): string => sha.slice(0, 7);

type Rec = Record<string, unknown>;
const rec = (v: unknown): Rec => (v && typeof v === 'object' && !Array.isArray(v) ? (v as Rec) : {});
const str = (v: unknown): string => (typeof v === 'string' ? v : '');
/** Text an agent wrote, with direction controls made visible so it cannot read differently from what it is. */
const shown = (v: unknown): string =>
  str(v).replace(/[\u061c\u200e\u200f\u202a-\u202e\u2066-\u2069]/g, (c) => `\u27e8U+${c.charCodeAt(0).toString(16).toUpperCase().padStart(4, '0')}\u27e9`);
const isId = (v: unknown): v is string => typeof v === 'string' && /^[A-Za-z0-9._-]{1,128}$/.test(v) && v !== '.' && v !== '..';
const num = (v: unknown): number => (typeof v === 'number' && Number.isFinite(v) ? v : 0);
const list = <T>(v: unknown, one: (raw: unknown) => T | null): T[] => (Array.isArray(v) ? v.map(one).filter((x): x is T => x !== null) : []);
const oneOf = <T extends string>(v: unknown, all: readonly T[]): T | null => (all.includes(v as T) ? (v as T) : null);

const VERBS: readonly MissionVerb[] = ['built', 'changed', 'repaired', 'reverted', 'failed'];

export function parseLetter(raw: unknown): MissionLetter | null {
  const r = rec(raw);
  const verb = oneOf(r.verb, VERBS);
  if (!isId(r.id) || !verb || !isToolName(r.tool)) return null;
  return { id: r.id, at: num(r.at), agent: shown(r.agent), tool: r.tool, verb, summary: shown(r.summary), sha: isSha(r.sha) ? r.sha : null, canReply: r.canReply === true };
}

export function parseTool(raw: unknown): MissionTool | null {
  const r = rec(raw);
  if (!isToolName(r.name) || !isSha(r.head)) return null;
  return { name: r.name, agent: shown(r.agent), head: r.head, lastGood: isSha(r.lastGood) ? r.lastGood : null, updatedAt: num(r.updatedAt) };
}

export function parseCommit(raw: unknown): ToolCommit | null {
  const r = rec(raw);
  if (!isSha(r.sha)) return null;
  return {
    sha: r.sha, at: num(r.at), author: shown(r.author), message: shown(r.message), test: oneOf(r.test, ['pass', 'fail', 'none'] as const) ?? 'none',
    files: num(r.files), reverts: isSha(r.reverts) ? r.reverts : null, revertable: r.revertable === true,
    revertedBy: isSha(r.revertedBy) ? r.revertedBy : null,
  };
}

function parseFile(raw: unknown): CommitFile | null {
  const r = rec(raw);
  const status = oneOf(r.status, ['added', 'modified', 'deleted'] as const);
  if (!str(r.path) || !status) return null;
  return { path: shown(r.path), status, additions: num(r.additions), deletions: num(r.deletions), patch: typeof r.patch === 'string' ? shown(r.patch) : null, truncated: r.truncated === true };
}

async function json(path: string, init?: RequestInit): Promise<Rec> {
  const res = await apiFetch(path, init);
  let body: Rec | null = null;
  try { body = rec(await res.json()); } catch { /* not JSON */ }
  if (!res.ok) throw new MissionsApiError(res.status, str(body?.code) || `http_${res.status}`);
  if (!body) throw new MissionsApiError(res.status, 'bad_response');
  return body;
}

function toolBase(tool: string): string {
  if (!isToolName(tool)) throw new MissionsApiError(400, 'invalid_tool');
  return `/api/missions/tools/${encodeURIComponent(tool)}`;
}

export async function fetchLetters(cursor?: string, signal?: AbortSignal): Promise<{ letters: MissionLetter[]; next: string | null }> {
  const body = await json(`/api/missions/letters?limit=30${cursor ? `&cursor=${encodeURIComponent(cursor)}` : ''}`, { signal });
  if (!Array.isArray(body.letters)) throw new MissionsApiError(502, 'bad_response');
  return { letters: list(body.letters, parseLetter), next: str(body.next) || null };
}

export async function fetchTools(signal?: AbortSignal): Promise<MissionTool[]> {
  const body = await json('/api/missions/tools', { signal });
  if (!Array.isArray(body.tools)) throw new MissionsApiError(502, 'bad_response');
  return list(body.tools, parseTool);
}

export async function fetchHistory(tool: string, before?: string, signal?: AbortSignal): Promise<ToolHistory> {
  const body = await json(`${toolBase(tool)}/commits?limit=30${before && isSha(before) ? `&before=${before}` : ''}`, { signal });
  if (!isSha(body.head) || !Array.isArray(body.commits)) throw new MissionsApiError(502, 'bad_response');
  return { tool, head: body.head, lastGood: isSha(body.lastGood) ? body.lastGood : null, commits: list(body.commits, parseCommit), next: isSha(body.next) ? body.next : null };
}

export async function fetchCommitFiles(tool: string, sha: string, signal?: AbortSignal): Promise<CommitFile[]> {
  if (!isSha(sha)) throw new MissionsApiError(400, 'invalid_sha');
  const body = await json(`${toolBase(tool)}/commits/${sha}`, { signal });
  if (!Array.isArray(body.files)) throw new MissionsApiError(502, 'bad_response');
  return list(body.files, parseFile);
}

/** One key per thing the person asked for, kept across retries so it happens once. */
export const newKey = (): string => `${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 12).padEnd(10, '0')}`;

const post = (body: Rec): RequestInit => ({ method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) });

/** Undo one commit with a new commit. `expectHead` is the head the person was looking at, so a tool the agent changed meanwhile is not touched. */
export async function revertCommit(tool: string, sha: string, expectHead: string, key: string): Promise<{ head: string; revertSha: string }> {
  if (!isSha(sha) || !isSha(expectHead)) throw new MissionsApiError(400, 'invalid_sha');
  const body = await json(`${toolBase(tool)}/revert`, post({ sha, expectHead, key }));
  if (!isSha(body.head) || !isSha(body.revertSha)) throw new MissionsApiError(502, 'bad_response');
  return { head: body.head, revertSha: body.revertSha };
}

/** The owner's answer to a letter. The server steers the run or starts a follow-up task. */
export async function replyToLetter(id: string, text: string, key: string): Promise<MissionReply> {
  if (!isId(id)) throw new MissionsApiError(400, 'invalid_letter');
  const body = await json(`/api/missions/letters/${encodeURIComponent(id)}/reply`, post({ text, key }));
  const delivered = oneOf(body.delivered, ['steered', 'task'] as const);
  if (!delivered || !isId(body.runId)) throw new MissionsApiError(502, 'bad_response');
  return { delivered, runId: body.runId };
}
