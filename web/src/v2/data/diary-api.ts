import { apiFetch, fetchStorage } from '../../shared/api';
import { diaryRequest } from '../../shared/diary-workspace';
import type { Project } from '../../shared/types';
import { readSuggestions, type TagSuggestion } from '../lib/diary-tag-suggest';
import { readPreview, readStatus, type ImportPreview, type StorageStatus } from '../lib/diary-storage-model';
import { browserZone, readOnThisDay, type OnThisDayEntry } from '../lib/diary-on-this-day';
import { t } from '../i18n';
import '../i18n/diary';

// The Diary's own requests for v2 (parity rows E4 to E7), on the same routes with the same bodies as classic's DiaryStorageStatus,
// DiaryWorkspaceTrash, DiaryWorkspaceImport, DiaryMarkdownWorkspace, DiaryConnectors and DiaryView (extras). A failed call keeps
// the server's own sentence on the Error; the screen words it with plainError and a fixed fallback, so a code, a route or a
// status line never reaches a person. Nothing here logs file text.

/** Throws an Error carrying the server's own sentence when it sent one (plainError decides whether it reads like one). */
export async function fail(r: Response, label: string): Promise<never> {
  const body = (await r.json().catch(() => ({}))) as { error?: unknown; code?: unknown };
  const e = new Error(typeof body.error === 'string' && body.error ? body.error : `${label} (${r.status})`) as Error & { status?: number; code?: string };
  e.status = r.status;
  if (typeof body.code === 'string') e.code = body.code;
  throw e;
}

const JSON_HEADERS = { 'Content-Type': 'application/json' };

// ── E5 storage health and the old-Diary copy ───────────────────────────────────────────────────

/** GET /api/diary/storage-status. Anything that is not a status is a failed read. */
export async function fetchStorageStatus(): Promise<StorageStatus> {
  const r = await apiFetch('/api/diary/storage-status');
  if (!r.ok) return fail(r, 'storage status');
  const s = readStatus(await r.json().catch(() => null));
  if (!s) throw new Error('storage status unreadable');
  return s;
}

/** Where the Diary's files are kept (GET /api/integrations/storage), or null when it cannot be read. Only its kind decides the copy offer. */
export async function fetchStorageKind(): Promise<string | null> {
  try { return (await fetchStorage()).kind; } catch { return null; }
}

/** POST /api/diary/storage-import with no body: looks at the old files and answers what would be copied. Nothing is changed. */
export async function previewStorageImport(): Promise<ImportPreview> {
  const r = await apiFetch('/api/diary/storage-import', { method: 'POST', headers: JSON_HEADERS, body: JSON.stringify({}) });
  if (!r.ok) return fail(r, 'import preview');
  const p = readPreview(await r.json().catch(() => null));
  if (!p) throw new Error('import preview unreadable');
  return p;
}

/** POST /api/diary/storage-import with the fingerprint of the preview that was looked at: copies and switches. */
export async function commitStorageImport(fingerprint: string): Promise<void> {
  const r = await apiFetch('/api/diary/storage-import', { method: 'POST', headers: JSON_HEADERS, body: JSON.stringify({ fingerprint }) });
  if (!r.ok) await fail(r, 'import');
}

// ── E6 Trash, export and ZIP import (the app-managed Diary) ────────────────────────────────────

export interface TrashRecord { id: string; path: string; version: string; state: 'trashed' | 'restored'; trashedAt: number }
export interface TrashPage { records: TrashRecord[]; next: string | null }

const validRecord = (r: unknown): r is TrashRecord => {
  const v = r as TrashRecord | null;
  return !!v && typeof v === 'object' && typeof v.id === 'string' && typeof v.path === 'string' && (v.state === 'trashed' || v.state === 'restored');
};

/** Runs a Diary request that can be slow, and says so in a fixed sentence when it is stopped after 65 seconds. */
async function slow<T>(path: string, body?: unknown): Promise<T> {
  const controller = new AbortController();
  const timer = window.setTimeout(() => controller.abort(), 65000);
  try { return await diaryRequest<T>(path, body, 'POST', controller.signal); }
  catch (e) { if (controller.signal.aborted) throw new Error(t('diary.api.slowTrash')); throw e; }
  finally { window.clearTimeout(timer); }
}

/** GET /api/diary/workspace-trash[?after=]: the Trash records, a page at a time. */
export async function listTrash(after = ''): Promise<TrashPage> {
  const page = await slow<TrashPage>(`workspace-trash${after ? `?after=${encodeURIComponent(after)}` : ''}`);
  if (!page || !Array.isArray(page.records) || !page.records.every(validRecord)) throw new Error('trash list unreadable');
  return { records: page.records, next: typeof page.next === 'string' ? page.next : null };
}

/** POST /api/diary/workspace-trash {action:'trash'}: moves the saved file at `path` (read at `version`) to Trash. `id` makes a retry safe. */
export async function trashFile(a: { id: string; path: string; version: string }): Promise<TrashRecord> {
  const r = await slow<TrashRecord>('workspace-trash', { action: 'trash', id: a.id, path: a.path, version: a.version });
  if (!validRecord(r) || r.id !== a.id || r.state !== 'trashed') throw new Error('trash answer unreadable');
  return r;
}

/** POST /api/diary/workspace-trash {action:'restore'}: puts a trashed file back at its original path, if nothing is there. */
export async function restoreFile(id: string): Promise<TrashRecord> {
  const r = await slow<TrashRecord>('workspace-trash', { action: 'restore', id });
  if (!validRecord(r) || r.id !== id || r.state !== 'restored') throw new Error('restore answer unreadable');
  return r;
}

/** GET /api/diary/workspace-export: the whole Diary as a ZIP (a Blob). Stops after five minutes. */
export async function exportWorkspace(): Promise<Blob> {
  const controller = new AbortController();
  const timer = window.setTimeout(() => controller.abort(), 300000);
  try {
    const r = await apiFetch('/api/diary/workspace-export', { signal: controller.signal });
    if (!r.ok) return await fail(r, 'export');
    if (!r.headers.get('content-type')?.startsWith('application/zip')) throw new Error('export unreadable');
    return await r.blob();
  } catch (e) {
    if (controller.signal.aborted) throw new Error(t('diary.api.slowExport'));
    throw e;
  } finally { window.clearTimeout(timer); }
}

export interface ZipPreview { alreadyApplied?: boolean; fingerprint: string; destination: string; fileCount: number; bytes: number; files: string[]; directories: string[]; conflicts: string[]; duplicates: string[] }
export interface ZipResult { fileCount: number; destination: string; alreadyApplied?: boolean }
export const MAX_ZIP_BYTES = 32 * 1024 * 1024;

const strings = (v: unknown): string[] => (Array.isArray(v) ? v.filter((x): x is string => typeof x === 'string') : []);

/** POST /api/diary/workspace-import?action=preview: uploads the ZIP and answers what it would add, into a new folder under Imports. Nothing is added. */
export async function previewZip(file: File, name: string): Promise<ZipPreview | ZipResult> {
  const v = await sendZip(file, new URLSearchParams({ action: 'preview', name }));
  if (v.alreadyApplied) return { fileCount: Number(v.fileCount) || 0, destination: String(v.destination ?? ''), alreadyApplied: true };
  if (typeof v.fingerprint !== 'string' || typeof v.destination !== 'string') throw new Error('import preview unreadable');
  return { fingerprint: v.fingerprint, destination: v.destination, fileCount: Number(v.fileCount) || 0, bytes: Number(v.bytes) || 0, files: strings(v.files), directories: strings(v.directories), conflicts: strings(v.conflicts), duplicates: strings(v.duplicates) };
}

/** POST /api/diary/workspace-import?action=apply with the fingerprint of the preview that was looked at. */
export async function applyZip(file: File, name: string, fingerprint: string): Promise<ZipResult> {
  const v = await sendZip(file, new URLSearchParams({ action: 'apply', name, fingerprint }));
  return { fileCount: Number(v.fileCount) || 0, destination: String(v.destination ?? '') };
}

async function sendZip(file: File, params: URLSearchParams): Promise<Record<string, unknown>> {
  if (file.size > MAX_ZIP_BYTES) throw new Error(t('diary.api.zipBig'));
  const controller = new AbortController();
  const timer = window.setTimeout(() => controller.abort(), 120000);
  try {
    const r = await apiFetch(`/api/diary/workspace-import?${params}`, { method: 'POST', headers: { 'Content-Type': 'application/zip' }, body: file, signal: controller.signal });
    if (!r.ok) return await fail(r, 'import');
    return ((await r.json().catch(() => null)) ?? {}) as Record<string, unknown>;
  } catch (e) {
    if (controller.signal.aborted) throw new Error(t('diary.api.slowImport'));
    throw e;
  } finally { window.clearTimeout(timer); }
}

// ── E7 Diary connectors (one app reads and writes this account's Diary files over one narrow endpoint) ──────────

export interface Connector { id: string; name: string; createdAt: number }
export interface MadeConnector { id: string; token: string; url: string }

export async function listConnectors(): Promise<Connector[]> {
  const r = await apiFetch('/api/profile/diary-connectors');
  if (!r.ok) return fail(r, 'connectors');
  const v = (await r.json().catch(() => null)) as { connectors?: unknown } | null;
  if (!Array.isArray(v?.connectors)) throw new Error('connectors unreadable');
  return (v.connectors as Connector[]).filter((c) => c && typeof c.id === 'string' && typeof c.name === 'string');
}

/** POST /api/profile/diary-connectors {name}: the credential comes back once. It is handed to the caller and kept nowhere else. */
export async function createConnector(name: string): Promise<MadeConnector> {
  const r = await apiFetch('/api/profile/diary-connectors', { method: 'POST', headers: JSON_HEADERS, body: JSON.stringify({ name }) });
  if (!r.ok) return fail(r, 'connector');
  const v = (await r.json().catch(() => null)) as { id?: unknown; token?: unknown } | null;
  if (!v || typeof v.token !== 'string' || !v.token) throw new Error('connector unreadable');
  return { id: typeof v.id === 'string' ? v.id : '', token: v.token, url: new URL('/api/diary-connector', window.location.origin).toString() };
}

/** A 404 means it is already gone, which is what was asked for. */
export async function revokeConnector(id: string): Promise<void> {
  const r = await apiFetch(`/api/profile/diary-connectors/${encodeURIComponent(id)}`, { method: 'DELETE' });
  if (!r.ok && r.status !== 404) await fail(r, 'revoke');
}

// ── E4 the Diary's extra attachments (files and tool sets kept apart from the entries) ─────────────────────

/** GET /api/diary/context: the extras project, or null when none was set up. Reading it changes nothing. */
export async function fetchExtras(): Promise<Project | null> {
  const r = await apiFetch('/api/diary/context');
  if (!r.ok) return fail(r, 'attachments');
  const v = (await r.json().catch(() => null)) as { project?: Project | null } | null;
  return v && v.project && typeof v.project.id === 'string' ? v.project : null;
}

/** POST /api/diary/context: sets the extras up (the server makes the project once) and answers it. */
export async function setUpExtras(): Promise<Project> {
  const r = await apiFetch('/api/diary/context', { method: 'POST' });
  if (!r.ok) return fail(r, 'attachments');
  const v = (await r.json().catch(() => null)) as { project?: Project | null } | null;
  if (!v?.project || typeof v.project.id !== 'string') throw new Error('attachments unreadable');
  return v.project;
}

/**
 * POST /api/diary/tag-suggestions: tags for one SAVED Diary file, made on the server from the file's own words (no model, nothing sent
 * out, nothing written). An empty list is a real answer ("nothing stands out"); a failed or unreadable call throws, so the screen can say so.
 */
export async function suggestDiaryTags(path: string, signal?: AbortSignal): Promise<TagSuggestion[]> {
  const r = await apiFetch('/api/diary/tag-suggestions', { method: 'POST', headers: JSON_HEADERS, body: JSON.stringify({ path }), signal });
  if (!r.ok) return fail(r, 'tag suggestions');
  const list = readSuggestions(await r.json().catch(() => null));
  if (!list) throw new Error('tag suggestions unreadable');
  return list;
}

// ── On this day (the entries of this month and day in earlier years) ──────────────────────────────

/** GET /api/diary/on-this-day?tz=: the date is taken in the browser's time zone. An answer that is not a list of entries is a failed read. */
export async function fetchOnThisDay(thisYear: number): Promise<OnThisDayEntry[]> {
  const zone = browserZone();
  const r = await apiFetch(`/api/diary/on-this-day${zone ? `?tz=${encodeURIComponent(zone)}` : ''}`);
  if (!r.ok) return fail(r, 'on this day');
  const cards = readOnThisDay(await r.json().catch(() => null), thisYear);
  if (!cards) throw new Error('on this day unreadable');
  return cards;
}
