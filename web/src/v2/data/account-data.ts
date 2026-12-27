import { apiFetch } from '../../shared/api';
import { ADVANCED_DEFAULT, normaliseStyle, type Advanced, type Preset } from '../../shared/response-style';
import '../i18n/account';
import { t, tPlural } from '../i18n';

// G2 Assistant, G3 Memory and G5 Your data: the account's own records. Every request here is one classic already
// makes (components/personalization, components/MemorySettings, components/data), with the same bodies. All of them
// belong to the signed-in person; none is an /api/admin route. Failures carry the server's own sentence when it
// sent one (`error`); the panes pass them through plainError so route names and status lines never reach the screen.

async function failure(r: Response, fallback: string): Promise<Error> {
  const body = (await r.json().catch(() => ({}))) as { error?: unknown };
  return new Error(typeof body.error === 'string' && body.error ? body.error : fallback);
}

const put = (url: string, body: unknown) => apiFetch(url, { method: 'PUT', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) });

// ---- Memory (GET and PUT /api/account/memory) ----

export interface AccountMemory { memories: string[]; useProjectMemories: boolean; updatedAt: number | null; maxItems: number; maxItemChars: number }

export function parseMemory(value: unknown): AccountMemory {
  const v = (value && typeof value === 'object' ? value : {}) as Record<string, unknown>;
  return {
    memories: Array.isArray(v.memories) ? v.memories.filter((m): m is string => typeof m === 'string') : [],
    useProjectMemories: v.useProjectMemories !== false,
    updatedAt: typeof v.updatedAt === 'number' ? v.updatedAt : null,
    maxItems: typeof v.maxItems === 'number' && v.maxItems > 0 ? v.maxItems : 50,
    maxItemChars: typeof v.maxItemChars === 'number' && v.maxItemChars > 0 ? v.maxItemChars : 300,
  };
}

export async function fetchAccountMemory(): Promise<AccountMemory> {
  const r = await apiFetch('/api/account/memory');
  if (!r.ok) throw await failure(r, t('account.data.couldNotLoad'));
  return parseMemory(await r.json());
}

export async function saveAccountMemory(memories: string[], useProjectMemories: boolean): Promise<AccountMemory> {
  const r = await put('/api/account/memory', { memories, useProjectMemories });
  if (!r.ok) throw await failure(r, t('account.data.couldNotSave'));
  return parseMemory(await r.json().catch(() => ({})));
}

// ---- Assistant and style (GET and PUT /api/account/instructions) ----

export interface AccountInstructions { text: string; style: Preset; advanced: Advanced; language: string; maxChars: number }

export function parseInstructions(value: unknown): AccountInstructions {
  const v = (value && typeof value === 'object' ? value : {}) as Record<string, unknown>;
  const s = normaliseStyle(v);
  return {
    text: typeof v.text === 'string' ? v.text : '',
    style: s.style, advanced: { ...ADVANCED_DEFAULT, ...s.advanced }, language: s.language,
    maxChars: typeof v.maxChars === 'number' && v.maxChars > 0 ? v.maxChars : 4000,
  };
}

export async function fetchInstructions(): Promise<AccountInstructions> {
  const r = await apiFetch('/api/account/instructions');
  if (!r.ok) throw await failure(r, t('account.data.couldNotLoad'));
  return parseInstructions(await r.json());
}

export async function saveInstructions(v: Pick<AccountInstructions, 'text' | 'style' | 'advanced' | 'language'>): Promise<AccountInstructions> {
  const r = await put('/api/account/instructions', { text: v.text, style: v.style, advanced: v.advanced, language: v.language.trim() });
  if (!r.ok) throw await failure(r, t('account.data.couldNotSave'));
  return parseInstructions(await r.json().catch(() => ({})));
}

// ---- Your data: retention (GET and PUT /api/account/retention), export, import ----

export interface Retention { days: number; periods: number[]; preview: Record<string, number> }

export function parseRetention(value: unknown): Retention {
  const v = (value && typeof value === 'object' ? value : {}) as Record<string, unknown>;
  const periods = Array.isArray(v.periods) ? v.periods.filter((n): n is number => typeof n === 'number' && n > 0) : [];
  const preview: Record<string, number> = {};
  if (v.preview && typeof v.preview === 'object') for (const [k, n] of Object.entries(v.preview)) if (typeof n === 'number') preview[k] = n;
  return { days: typeof v.days === 'number' && v.days > 0 ? v.days : 0, periods: periods.length ? periods : [30, 90, 365], preview };
}

export async function fetchRetention(): Promise<Retention> {
  const r = await apiFetch('/api/account/retention');
  if (!r.ok) throw await failure(r, t('account.data.couldNotLoad'));
  return parseRetention(await r.json());
}

/** `confirmDeletes` is how many chats the person was told would go right away; the server refuses if more would. */
export async function saveRetention(days: number, confirmDeletes: number): Promise<{ deleted: number }> {
  const r = await put('/api/account/retention', { days, confirmDeletes });
  const body = (await r.json().catch(() => ({}))) as { deleted?: unknown; error?: unknown };
  if (!r.ok) throw new Error(typeof body.error === 'string' && body.error ? body.error : t('account.data.couldNotSave'));
  return { deleted: typeof body.deleted === 'number' ? body.deleted : 0 };
}

/** Why there is no export now, by the server's `code` (noevia-server export_routes.rs); its own sentences are English. */
async function exportFailure(r: Response): Promise<Error> {
  const body = (await r.clone().json().catch(() => ({}))) as { code?: unknown } | null;
  switch (body?.code) {
    case 'exportRunning': return new Error(t('account.data.exportRunning'));
    case 'exportsBusy': return new Error(t('account.data.exportsBusy'));
    case 'exportNoSpace': return new Error(t('account.data.exportNoSpace'));
    default: return failure(r, t('account.data.couldNotExport'));
  }
}

/** The export is a ZIP; it is handed to the browser as a download and its file name is returned. */
export async function downloadConversations(): Promise<string> {
  const r = await apiFetch('/api/export/conversations');
  if (!r.ok) throw await exportFailure(r);
  if (!r.headers.get('content-type')?.startsWith('application/zip')) throw new Error(t('account.data.couldNotExport'));
  const name = /filename="([^"]+)"/.exec(r.headers.get('content-disposition') || '')?.[1] || 'noevia-conversations.zip';
  const url = URL.createObjectURL(await r.blob());
  const anchor = document.createElement('a');
  anchor.href = url;
  anchor.download = name;
  anchor.click();
  window.setTimeout(() => URL.revokeObjectURL(url), 60000);
  return name;
}

export interface ImportResult { imported: number; skipped: unknown[]; projectsCreated: number }

/** `parsed` is the already-parsed conversations.json (see components/data/readExport.ts). */
export async function importConversations(parsed: unknown): Promise<ImportResult> {
  const r = await apiFetch('/api/import/conversations', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(parsed) });
  const body = (await r.json().catch(() => ({}))) as { imported?: unknown; skipped?: unknown; projectsCreated?: unknown; error?: unknown };
  if (!r.ok) throw new Error(typeof body.error === 'string' && body.error ? body.error : t('account.data.couldNotImport'));
  return { imported: Number(body.imported) || 0, skipped: Array.isArray(body.skipped) ? body.skipped : [], projectsCreated: Number(body.projectsCreated) || 0 };
}

/** The reasons the import route gives for a skipped chat (crates/server-projects import.rs, as classic's import-summary.ts). */
const ALREADY = 'already in this account';

/** One sentence per distinct reason, so "the file's copy differs" is not hidden as "already here". */
export function skippedSentences(skipped: unknown[]): string[] {
  const counts = { here: 0, differs: 0, repeated: 0, other: 0 };
  for (const item of skipped) {
    const reason = typeof (item as { reason?: unknown } | null)?.reason === 'string' ? (item as { reason: string }).reason : '';
    if (reason === ALREADY) counts.here += 1;
    else if (reason.startsWith(`${ALREADY};`)) counts.differs += 1;
    else if (reason === 'repeated in this file') counts.repeated += 1;
    else counts.other += 1;
  }
  const out: string[] = [];
  if (counts.here) out.push(tPlural('account.data.skipHere', counts.here));
  if (counts.differs) out.push(tPlural('account.data.skipDiffers', counts.differs));
  if (counts.repeated) out.push(tPlural('account.data.skipRepeated', counts.repeated));
  if (counts.other) out.push(tPlural('account.data.skipOther', counts.other));
  return out;
}

export function importSummary(r: ImportResult): string {
  return [
    tPlural('account.data.imported', r.imported),
    ...skippedSentences(r.skipped),
    r.projectsCreated ? tPlural('account.data.projectsCreated', r.projectsCreated) : '',
  ].filter(Boolean).join(' ');
}
