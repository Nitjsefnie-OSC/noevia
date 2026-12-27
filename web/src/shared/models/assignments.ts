// #1662: what each model-backed service uses (GET /api/models/assignments). Kept React-free.
import { apiFetch } from '../api';

export type ServiceId = 'embedding' | 'reranker' | 'decision' | 'sensitivity' | 'ocr' | 'documents';
/** 'unloaded' (#1795): embedding only, its model is installed but not loaded, as its card says. */
export type ServiceState = 'active' | 'switching' | 'missing' | 'off' | 'unloaded';
export interface ServiceAssignment {
  id: ServiceId; model: string | null; state: ServiceState; canChange: boolean;
  next?: string; ready?: boolean;
  /** Admins only. Embedding: { model, profile }; reranker: names. */
  options?: (string | { model: string; profile: string; served?: boolean })[];
  baseUrl?: string | null;
  /** #1668: noevia runs this embedding service itself, so a switch loads the model first. */
  managed?: boolean;
  /** #1668: admins only, managed service: "Turn embedding off" is possible now. */
  canTurnOff?: boolean;
  /** #1796, decision, admins only: 'admin' when the address saved in Settings replaces the deployment's. */
  source?: 'admin' | 'deployment' | 'machine';
  /** #1796, sensitivity: true when the check uses the decision service itself. */
  shared?: boolean;
  /** #1666, decision, admins only: 'admin' when the model was chosen in Settings; the ids that can be chosen and the deployment's. */
  modelSource?: 'admin';
  models?: string[];
  deploymentModel?: string;
  /** #1665, reranker, admins only: the runtime switch (never an address). */
  enabled?: boolean;
  choice?: string | null;
  choices?: RerankerChoice[];
}
/** #1665: a reranker this server can use: 'tei' or 'llamacpp:<preset>'. */
export interface RerankerChoice { id: string; backend: 'tei' | 'llamacpp'; model: string }
/** #1816: the reranker choice to show and to send back. A saved choice is kept even when it is not in `choices` (a
 *  llama.cpp preset not currently offered); turning reranking off must not drop it. '' when nothing is saved. */
export const rerankerCurrent = (svc: Pick<ServiceAssignment, 'choice' | 'choices'>): string =>
  typeof svc.choice === 'string' && svc.choice && ((svc.choices || []).some((c) => c.id === svc.choice) || svc.choice.startsWith('llamacpp:')) ? svc.choice : '';

export interface Assignments { admin: boolean; services: ServiceAssignment[]; available?: boolean }

export async function fetchAssignments(): Promise<Assignments> {
  const r = await apiFetch('/api/models/assignments');
  if (!r.ok) throw Error(`HTTP ${r.status}`);
  const v = await r.json() as Assignments;
  return { admin: v.admin === true, services: Array.isArray(v.services) ? v.services : [], available: v.available };
}

/** How the Diary's half of a step went. 'none': no Diary on this server. */
export type DiaryHalf = 'ok' | 'pending' | 'failed' | 'none';
/** 'done': search uses the new model everywhere; 'reindexing': the projects are still building it;
 *  'diaryPending' / 'diaryFailed': the projects switched but the Diary is still re-indexing, or
 *  refused (#1668 review: a 207 is not a full success). */
export type SwitchOutcome = 'done' | 'reindexing' | 'diaryPending' | 'diaryFailed';

type EmbedReply = { projects?: { error?: string; code?: string }; diary?: { error?: string; code?: string } };
export function diaryHalf(diary: EmbedReply['diary']): DiaryHalf {
  if (!diary) return 'none';
  if (!diary.error) return 'ok';
  if (diary.code === 'notConfigured') return 'none';
  return diary.code === 'notReady' ? 'pending' : 'failed';
}

/** The outcome of a switch whose projects half finished, given the Diary's half of each step. */
export function finished(steps: { diary: DiaryHalf }[]): SwitchOutcome {
  if (steps.some((s) => s.diary === 'failed')) return 'diaryFailed';
  if (steps.some((s) => s.diary === 'pending')) return 'diaryPending';
  return 'done';
}
