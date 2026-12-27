// Pure rules for copying single text files from connected storage into a project (POST /api/integrations/storage/file
// then additive POST /api/projects/:id/upload via uploadProjectFile + uploadUnderFreeName).
// Read-only on connected storage: nothing in storage is ever overwritten or deleted.
// Never sends the project's full file list back, so another open tab's files are never overwritten or deleted.
import type { SourceUploadBody, StorageBrowseEntry, StorageFilePreview, UploadProgress } from '../../shared/api';
import { uploadTakenNames, uploadUnderFreeName } from '../../shared/project-files';
import { storageCodeText, uploadUnreadableReason } from '../../shared/source-status';
import type { Project } from '../../shared/types';
import { OFFLINE_ERROR_RE } from './connections-model';
import '../i18n/projects';
import { t } from '../i18n';

/** Extensions the server's POST /api/integrations/storage/file accepts (rs/crates/server-storage-reads/src/protocol.rs). */
export const SUPPORTED_STORAGE_EXTS: readonly string[] = [
  '.txt', '.md', '.markdown', '.json', '.csv', '.yml', '.yaml',
  '.ts', '.tsx', '.js', '.jsx', '.py', '.sh', '.html', '.css',
];

/** Server cap on project file names (UTF-16 code units). */
export const MAX_PROJECT_FILE_NAME = 200;

/** Server preview cap in rs/crates/server-storage-reads/src/lib.rs (PREVIEW_UNITS = 200_000, TEXT_BYTES = 800_000).
 *  Any file larger than 200,000 bytes is likely to be cut off to its first part, so we warn before copying. */
export const LONG_STORAGE_FILE_BYTES = 200_000;

/** Bidi format/override/isolate/mark controls plus C0/DEL/C1 control characters. */
const UNSAFE_NAME_CHARS = /[\u0000-\u001f\u007f-\u009f\u061c\u200e\u200f\u202a-\u202e\u2066-\u2069]/g;

/** Removes bidi direction controls, C0/C1 control characters, and stray lone UTF-16 surrogates. */
export function stripUnsafeNameChars(raw: string): string {
  const cleaned = String(raw || '').replace(UNSAFE_NAME_CHARS, '');
  let out = '';
  for (let i = 0; i < cleaned.length; i++) {
    const code = cleaned.charCodeAt(i);
    if (code >= 0xd800 && code <= 0xdbff) {
      const next = cleaned.charCodeAt(i + 1);
      if (next >= 0xdc00 && next <= 0xdfff) {
        out += cleaned[i] + cleaned[i + 1];
        i += 1;
      }
      continue;
    }
    if (code >= 0xdc00 && code <= 0xdfff) continue;
    out += cleaned[i];
  }
  return out;
}

/** Cuts text to at most `maxUnits` UTF-16 code units without splitting a surrogate pair. */
export function truncateUtf16Safe(text: string, maxUnits: number): string {
  if (maxUnits <= 0) return '';
  if (text.length <= maxUnits) return text;
  let end = maxUnits;
  const last = text.charCodeAt(end - 1);
  if (last >= 0xd800 && last <= 0xdbff) end -= 1;
  return text.slice(0, end);
}

export function extensionOf(name: string): string {
  const base = stripUnsafeNameChars(name.split(/[/\\]/).filter(Boolean).pop() || name).trim();
  const dot = base.lastIndexOf('.');
  return dot > 0 ? base.slice(dot).toLowerCase() : '';
}

export function isSupportedStorageFile(entry: Pick<StorageBrowseEntry, 'name' | 'ext' | 'isDir'>): boolean {
  if (entry.isDir) return false;
  const ext = (entry.ext || extensionOf(entry.name)).toLowerCase();
  return SUPPORTED_STORAGE_EXTS.includes(ext);
}

export function isLongStorageFile(entry: Pick<StorageBrowseEntry, 'isDir' | 'size'>): boolean {
  return !entry.isDir && entry.size != null && entry.size > LONG_STORAGE_FILE_BYTES;
}

function splitFileName(clean: string): { stem: string; ext: string } {
  const dot = clean.lastIndexOf('.');
  const hasExt = dot > 0 && clean.length - dot <= 20;
  return hasExt ? { stem: clean.slice(0, dot), ext: clean.slice(dot) } : { stem: clean, ext: '' };
}

/** Sanitizes an untrusted storage filename: removes direction/control marks, rejects "." / "..",
 *  appends the localized "(first part)" tag when truncated, and caps at 200 UTF-16 units on whole characters. */
export function sanitizeProjectFileName(
  rawName: string,
  options?: { truncated?: boolean; firstPartTag?: string },
): string {
  const segments = String(rawName || '').split(/[/\\]/).filter(Boolean);
  const last = segments.length ? segments[segments.length - 1] : '';
  let clean = stripUnsafeNameChars(last).trim();
  if (!clean || clean === '.' || clean === '..') clean = 'file.txt';
  const { stem, ext } = splitFileName(clean);
  if (options?.truncated) {
    const tag = stripUnsafeNameChars(options.firstPartTag ?? t('projects.storageCopy.firstPartTag')).trim() || 'first part';
    const marker = ` (${tag})`;
    const alreadyTagged = stem.toLowerCase().endsWith(marker.toLowerCase());
    if (!alreadyTagged) {
      const budget = Math.max(1, MAX_PROJECT_FILE_NAME - marker.length - ext.length);
      const head = truncateUtf16Safe(stem, budget) || 'file';
      return `${head}${marker}${ext}`;
    }
  }
  const budget = Math.max(1, MAX_PROJECT_FILE_NAME - ext.length);
  const head = truncateUtf16Safe(stem, budget) || 'file';
  return `${head}${ext}`;
}

/** Ensures a numbered candidate (e.g. from uploadUnderFreeName) stays <= 200 UTF-16 units at whole characters. */
export function fitProjectFileName(candidate: string): string {
  if (candidate.length <= MAX_PROJECT_FILE_NAME) return candidate;
  const { stem, ext } = splitFileName(candidate);
  const numSuffix = /\s\(\d+\)$/.exec(stem);
  const suffix = numSuffix ? numSuffix[0] : '';
  const baseStem = numSuffix ? stem.slice(0, stem.length - suffix.length) : stem;
  const budget = Math.max(1, MAX_PROJECT_FILE_NAME - suffix.length - ext.length);
  const head = truncateUtf16Safe(baseStem, budget) || 'file';
  return `${head}${suffix}${ext}`;
}

/** Returns a unique project file name within 200 UTF-16 units (case-insensitive, surrogate-safe, no bidi/control marks). */
export function uniqueProjectFileName(
  rawName: string,
  taken: readonly string[],
  options?: { truncated?: boolean; firstPartTag?: string },
): string {
  const base = sanitizeProjectFileName(rawName, options);
  const { stem, ext } = splitFileName(base);
  const fit = (suffix: string) => {
    const budget = Math.max(1, MAX_PROJECT_FILE_NAME - suffix.length - ext.length);
    const head = truncateUtf16Safe(stem, budget) || 'file';
    return `${head}${suffix}${ext}`;
  };
  const used = new Set(taken.map((name) => name.toLowerCase()));
  const first = fit('');
  if (!used.has(first.toLowerCase())) return first;
  for (let n = 2; ; n++) {
    const candidate = fit(` (${n})`);
    if (!used.has(candidate.toLowerCase())) return candidate;
  }
}

/** Encodes a UTF-8 string to base64 without Node-only globals (works in browsers and Node). */
export function utf8ToBase64(text: string): string {
  const bytes = new TextEncoder().encode(text);
  let bin = '';
  for (let i = 0; i < bytes.length; i += 0x8000) {
    bin += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
  }
  return btoa(bin);
}

/** Plain wording for a failed POST /api/integrations/storage/file read (never raw server words). */
export function storageReadProblem(e: unknown): string {
  const { code, message = '', status } = (e ?? {}) as { code?: string; message?: string; status?: number };
  if (code === 'diary_tainted_external_refused') return t('projects.storageCopy.errDiaryLock');
  if (/not a supported text file/i.test(message)) return t('projects.storageCopy.errUnsupported');
  if (/no browsable storage/i.test(message)) return t('projects.storageCopy.errNoStorage');
  if (/not approved for member connections/i.test(message)) return t('projects.storageCopy.errNotAllowed');
  const answered = /^(storage|the storage server|WebDAV|S3) returned (\d{3})\b/.exec(message);
  const remoteStatus = answered ? Number(answered[2]) : 0;
  if (status === 401 || remoteStatus === 401) return t('projects.storageCopy.errSignIn');
  if (status === 403 || remoteStatus === 403) return t('projects.storageCopy.errNoPermission');
  if (status === 404 || remoteStatus === 404) return t('projects.storageCopy.errNotFound');
  if (status === 429 || remoteStatus === 429) return t('projects.storageCopy.errThrottled');
  if (status === 503) return t('projects.storageCopy.errBusy');
  if (status === 504 || /did not answer in time|aborted due to timeout/i.test(message)) return t('projects.storageCopy.errTimeout');
  if (OFFLINE_ERROR_RE.test(message)) return t('projects.storageCopy.errUnreachable');
  if (status === 400) return t('projects.storageCopy.errBadPath');
  return t('projects.storageCopy.errReadFailed');
}

/** Plain wording for a failed POST /api/projects/:id/upload while copying a storage file (never raw server words). */
export function projectSaveProblem(e: unknown): string {
  const { code, message = '', status } = (e ?? {}) as { code?: string; message?: string; status?: number };
  if (code === 'noFreeName') return t('projects.storageCopy.errNoFreeName');
  if (code === 'diary_tainted_external_refused') return t('projects.storageCopy.errDiaryLock');
  const coded = storageCodeText(code);
  if (coded) return coded;
  if (status === 413) return t('projects.storageCopy.errTooLarge');
  if (status === 403) return t('projects.storageCopy.errNoPermission');
  if (status === 404) return t('projects.storageCopy.errProjectGone');
  if (status === 429 || status === 503) return t('projects.storageCopy.errBusy');
  if (OFFLINE_ERROR_RE.test(message) || /upload connection failed/i.test(message)) return t('projects.storageCopy.errUnreachable');
  if (/upload timed out|did not answer in time/i.test(message)) return t('projects.storageCopy.errTimeout');
  if (/source limit|file limit|too many (?:files|sources)|maximum.*sources/i.test(message)) return t('projects.storageCopy.errProjectFull');
  return t('projects.storageCopy.errSaveFailed');
}

export interface StoragePickItem { path: string; name: string }
export interface CopiedFileOutcome { path: string; originalName: string; savedName: string; renamed: boolean; truncated: boolean }
export interface FailedFileOutcome { path: string; originalName: string; reason: string }
export interface CopyBatchResult { copied: CopiedFileOutcome[]; notCopied: FailedFileOutcome[]; stopped: boolean }

export type StorageProjectUploadResult = {
  name?: string;
  path?: string;
  bytes?: number;
  unchanged?: boolean;
  attachment?: { state?: string; reason?: string; reasonId?: string; reasonParams?: Record<string, string | number> };
  document?: { state?: string; error?: string; errorId?: string };
};

export type StorageProjectUploader = (
  projectId: string,
  body: SourceUploadBody,
  progress?: (value: UploadProgress) => void,
) => Promise<StorageProjectUploadResult>;

/**
 * Copies selected files sequentially from connected storage into a project via additive POST /api/projects/:id/upload
 * (uploadProjectFile + uploadUnderFreeName). Never sends the project's file list back, so concurrent tabs' files are
 * never deleted or overwritten. Only marks a file copied under the name the server confirmed holding.
 * Checks `signal?.aborted` before each file and before uploading so leaving the page or pressing Stop ends cleanly
 * after the current file.
 */
export async function copyStorageFilesToProject({
  project,
  selected,
  readFile,
  uploadFile,
  onProgress,
  signal,
}: {
  project: Pick<Project, 'id' | 'files' | 'projectFolder'>;
  selected: readonly StoragePickItem[];
  readFile: (path: string) => Promise<StorageFilePreview>;
  uploadFile: StorageProjectUploader;
  onProgress?: (index: number, total: number, name: string) => void;
  signal?: AbortSignal;
}): Promise<CopyBatchResult> {
  const takenEntries = uploadTakenNames(project);
  const copied: CopiedFileOutcome[] = [];
  const notCopied: FailedFileOutcome[] = [];
  let stopped = false;

  for (let i = 0; i < selected.length; i++) {
    if (signal?.aborted) {
      stopped = true;
      break;
    }
    const item = selected[i];
    const displayOriginal = stripUnsafeNameChars(item.name).trim() || 'file.txt';
    onProgress?.(i, selected.length, displayOriginal);

    let preview: StorageFilePreview;
    try {
      preview = await readFile(item.path);
    } catch (e) {
      notCopied.push({ path: item.path, originalName: displayOriginal, reason: storageReadProblem(e) });
      continue;
    }

    if (signal?.aborted) {
      stopped = true;
      break;
    }

    const truncated = preview.truncated === true;
    const baseName = sanitizeProjectFileName(preview.name || item.name, { truncated });
    // Mirror case-insensitive collisions into the taken list so uploadUnderFreeName avoids case-only duplicates too.
    const lowerTaken = new Set(takenEntries.map((entry) => entry.name.toLowerCase()));
    const takenForFile = [...takenEntries];
    const { stem, ext } = splitFileName(baseName);
    if (lowerTaken.has(baseName.toLowerCase())) takenForFile.push({ name: baseName });
    for (let n = 2; n <= 100; n++) {
      const probe = `${stem} (${n})${ext}`;
      if (lowerTaken.has(probe.toLowerCase())) takenForFile.push({ name: probe });
    }

    const dataBase64 = utf8ToBase64(preview.content ?? '');
    let uploaded: { name: string; result: StorageProjectUploadResult };
    try {
      uploaded = await uploadUnderFreeName(baseName, takenForFile, (candidate) =>
        uploadFile(project.id, { name: fitProjectFileName(candidate), dataBase64 }),
      );
    } catch (e) {
      notCopied.push({ path: item.path, originalName: displayOriginal, reason: projectSaveProblem(e) });
      continue;
    }

    const rawServerName = typeof uploaded.result?.name === 'string' && uploaded.result.name.trim()
      ? uploaded.result.name.trim()
      : (typeof uploaded.result?.path === 'string' && uploaded.result.path.trim()
        ? uploaded.result.path.split('/').filter(Boolean).pop() || ''
        : '');
    const unreadable = uploadUnreadableReason(uploaded.result);
    if (!rawServerName || unreadable) {
      notCopied.push({ path: item.path, originalName: displayOriginal, reason: t('projects.storageCopy.errSaveFailed') });
      continue;
    }

    const serverName = stripUnsafeNameChars(rawServerName).trim() || rawServerName;
    takenEntries.push({ name: serverName });
    copied.push({
      path: item.path,
      originalName: displayOriginal,
      savedName: serverName,
      renamed: serverName.toLowerCase() !== baseName.toLowerCase(),
      truncated,
    });
  }

  return { copied, notCopied, stopped };
}
