import { apiFetch } from '../../shared/api';

// Missions and tools: what agents built, fixed or undid in their sandbox tool folders, and one-click undo.
//
// CONTRACT for the backend lane (the sandbox auto-git). Same origin, session auth + CSRF, scoped to the signed-in account. Behind the
// `agentMissions` switch: while it is off, /api/features does not list it and every route below answers 404. Times are epoch ms, every
// `sha` is the full 40 lower-case hex characters, `tool` is the folder name (^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$).
//
//   GET  /api/missions/letters?before=<ms>&limit=30   -> { letters: MissionLetter[], next: number | null }      newest first
//   GET  /api/missions/tools                          -> { tools: MissionTool[] }
//   GET  /api/missions/tools/{tool}/commits?before=<sha>&limit=30
//                                                     -> { tool, head, lastGood, commits: ToolCommit[], next: sha | null }   newest first
//   GET  /api/missions/tools/{tool}/commits/{sha}     -> { sha, files: CommitFile[] }                            patch = unified diff, at most 64 KiB
//   POST /api/missions/tools/{tool}/revert  { sha, expectHead }
//                                                     -> { head, revertSha }   a NEW commit that undoes `sha`; history is never rewritten
//                                                     409 { error: 'head_moved' }       the tool's head is no longer `expectHead`
//                                                     409 { error: 'revert_conflict' }  later commits build on it
//
// Owner replies need no new route: a letter's `reply` names a run (POST /api/agents/runs/{id}/steer) or a session
// (POST /hermes/api/sessions/{id}/queue), the two steer queues that already exist.

export type MissionVerb = 'built' | 'changed' | 'repaired' | 'reverted' | 'failed';
export interface MissionReplyTarget { kind: 'run' | 'session'; id: string }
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
  reply: MissionReplyTarget | null;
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
  /** False for a commit that cannot be undone on its own (the first one). */
  revertable: boolean;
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
const num = (v: unknown): number => (typeof v === 'number' && Number.isFinite(v) ? v : 0);
const list = <T>(v: unknown, one: (raw: unknown) => T | null): T[] => (Array.isArray(v) ? v.map(one).filter((x): x is T => x !== null) : []);
const oneOf = <T extends string>(v: unknown, all: readonly T[]): T | null => (all.includes(v as T) ? (v as T) : null);

const VERBS: readonly MissionVerb[] = ['built', 'changed', 'repaired', 'reverted', 'failed'];

function parseReply(raw: unknown): MissionReplyTarget | null {
  const r = rec(raw);
  const kind = oneOf(r.kind, ['run', 'session'] as const);
  const id = str(r.id);
  return kind && /^[A-Za-z0-9._-]{1,128}$/.test(id) && id !== '.' && id !== '..' ? { kind, id } : null;
}

export function parseLetter(raw: unknown): MissionLetter | null {
  const r = rec(raw);
  const verb = oneOf(r.verb, VERBS);
  if (!str(r.id) || !verb || !isToolName(r.tool)) return null;
  return { id: str(r.id), at: num(r.at), agent: str(r.agent), tool: r.tool, verb, summary: str(r.summary), sha: isSha(r.sha) ? r.sha : null, reply: parseReply(r.reply) };
}

export function parseTool(raw: unknown): MissionTool | null {
  const r = rec(raw);
  if (!isToolName(r.name) || !isSha(r.head)) return null;
  return { name: r.name, agent: str(r.agent), head: r.head, lastGood: isSha(r.lastGood) ? r.lastGood : null, updatedAt: num(r.updatedAt) };
}

export function parseCommit(raw: unknown): ToolCommit | null {
  const r = rec(raw);
  if (!isSha(r.sha)) return null;
  return {
    sha: r.sha, at: num(r.at), author: str(r.author), message: str(r.message), test: oneOf(r.test, ['pass', 'fail', 'none'] as const) ?? 'none',
    files: num(r.files), reverts: isSha(r.reverts) ? r.reverts : null, revertable: r.revertable === true,
  };
}

function parseFile(raw: unknown): CommitFile | null {
  const r = rec(raw);
  const status = oneOf(r.status, ['added', 'modified', 'deleted'] as const);
  if (!str(r.path) || !status) return null;
  return { path: str(r.path), status, additions: num(r.additions), deletions: num(r.deletions), patch: typeof r.patch === 'string' ? r.patch : null, truncated: r.truncated === true };
}

async function json(path: string, init?: RequestInit): Promise<Rec> {
  const res = await apiFetch(path, init);
  let body: Rec | null = null;
  try { body = rec(await res.json()); } catch { /* not JSON */ }
  if (!res.ok) throw new MissionsApiError(res.status, str(body?.error) || `http_${res.status}`);
  if (!body) throw new MissionsApiError(res.status, 'bad_response');
  return body;
}

function toolBase(tool: string): string {
  if (!isToolName(tool)) throw new MissionsApiError(400, 'invalid_tool');
  return `/api/missions/tools/${encodeURIComponent(tool)}`;
}

export async function fetchLetters(before?: number, signal?: AbortSignal): Promise<{ letters: MissionLetter[]; next: number | null }> {
  const body = await json(`/api/missions/letters?limit=30${before ? `&before=${before}` : ''}`, { signal });
  if (!Array.isArray(body.letters)) throw new MissionsApiError(502, 'bad_response');
  return { letters: list(body.letters, parseLetter), next: typeof body.next === 'number' ? body.next : null };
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

/** Undo one commit with a new commit. `expectHead` is the head the person was looking at, so a tool the agent changed meanwhile is not touched. */
export async function revertCommit(tool: string, sha: string, expectHead: string): Promise<{ head: string; revertSha: string }> {
  if (!isSha(sha) || !isSha(expectHead)) throw new MissionsApiError(400, 'invalid_sha');
  const body = await json(`${toolBase(tool)}/revert`, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ sha, expectHead }) });
  if (!isSha(body.head) || !isSha(body.revertSha)) throw new MissionsApiError(502, 'bad_response');
  return { head: body.head, revertSha: body.revertSha };
}
