// Pure rules for copying single text files from connected storage into a project (POST /api/integrations/storage/file
// then additive POST /api/projects/:id/upload via uploadProjectFile + uploadUnderFreeName).
// Read-only on connected storage: nothing in storage is ever overwritten or deleted.
// Never sends the project's full file list back, so another open tab's files are never overwritten or deleted.
import type { SourceUploadBody, StorageBrowseEntry, StorageFilePreview, UploadProgress } from '../../shared/api';
import { uploadTakenNames, uploadUnderFreeName } from '../../shared/project-files';
import { uploadUnreadableReason } from '../../shared/source-status';
import type { Project, ProjectFile } from '../../shared/types';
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

/** Server preview caps in rs/crates/server-storage-reads/src/lib.rs:
 *  - PREVIEW_UNITS = 200_000 UTF-16 code units (ASCII > 200 kB truncates; multi-byte UTF-8 up to 800 kB may fit whole)
 *  - TEXT_BYTES = 800_000 UTF-8 bytes (always truncated regardless of script) */
export const STORAGE_MAY_TRUNCATE_BYTES = 200_000;
export const STORAGE_MUST_TRUNCATE_BYTES = 800_000;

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

/** Honest pre-copy length hint: >800,000 bytes always truncates; 200,000..800,000 bytes may truncate; <200,000 none.
 *  After copying, the server's own `truncated` boolean always decides. */
export function storageFileLengthHint(entry: Pick<StorageBrowseEntry, 'isDir' | 'size'>): 'none' | 'maybe' | 'truncated' {
  if (entry.isDir || entry.size == null) return 'none';
  if (entry.size > STORAGE_MUST_TRUNCATE_BYTES) return 'truncated';
  if (entry.size >= STORAGE_MAY_TRUNCATE_BYTES) return 'maybe';
  return 'none';
}

function splitFileName(clean: string): { stem: string; ext: string } {
  const dot = clean.lastIndexOf('.');
  const hasExt = dot > 0 && clean.length - dot <= 20;
  return hasExt ? { stem: clean.slice(0, dot), ext: clean.slice(dot) } : { stem: clean, ext: '' };
}

/**
 * Single name-fitting function for project copies:
 * - Removes bidi direction controls, C0/C1 controls, and stray lone surrogates; rejects "." and "..".
 * - Always keeps the file extension, the localized "(first part)" tag (when truncated or already present),
 *   and any collision copy number " (N)" intact at the end — shortening only the stem in front of them
 *   on whole UTF-16 characters so the result is always <= 200 UTF-16 code units.
 */
export function formatProjectFileName(
  rawName: string,
  options?: { truncated?: boolean; copyNumber?: number; firstPartTag?: string },
): string {
  const segments = String(rawName || '').split(/[/\\]/).filter(Boolean);
  const last = segments.length ? segments[segments.length - 1] : '';
  let clean = stripUnsafeNameChars(last).trim();
  if (!clean || clean === '.' || clean === '..') clean = 'file.txt';
  const { stem, ext } = splitFileName(clean);
  const tag = stripUnsafeNameChars(options?.firstPartTag ?? t('projects.storageCopy.firstPartTag')).trim() || 'first part';
  const partMarker = ` (${tag})`;

  let baseStem = stem;
  let keepMarker = '';
  const hasExistingMarker = baseStem.toLowerCase().endsWith(partMarker.toLowerCase());
  if (hasExistingMarker) {
    baseStem = baseStem.slice(0, baseStem.length - partMarker.length).trimEnd() || 'file';
    keepMarker = partMarker;
  } else if (options?.truncated) {
    keepMarker = partMarker;
  }

  const numSuffix = options?.copyNumber && options.copyNumber >= 2 ? ` (${options.copyNumber})` : '';
  const tail = `${keepMarker}${numSuffix}${ext}`;
  const budget = Math.max(1, MAX_PROJECT_FILE_NAME - tail.length);
  const head = truncateUtf16Safe(baseStem, budget).trimEnd() || 'file';
  return `${head}${tail}`;
}

/** Returns a unique project file name within 200 UTF-16 units (case-insensitive, surrogate-safe, no bidi/control marks). */
export function uniqueProjectFileName(
  rawName: string,
  taken: readonly string[],
  options?: { truncated?: boolean; firstPartTag?: string },
): string {
  const used = new Set(taken.map((name) => name.toLowerCase()));
  const first = formatProjectFileName(rawName, options);
  if (!used.has(first.toLowerCase())) return first;
  for (let n = 2; ; n++) {
    const candidate = formatProjectFileName(rawName, { ...options, copyNumber: n });
    if (!used.has(candidate.toLowerCase())) return candidate;
  }
}

/** Encodes a UTF-8 string to base64 and reports its exact UTF-8 bytes. */
export function utf8ToBase64WithBytes(text: string): { dataBase64: string; bytes: number; encoded: Uint8Array } {
  const encoded = new TextEncoder().encode(text);
  let bin = '';
  for (let i = 0; i < encoded.length; i += 0x8000) {
    bin += String.fromCharCode(...encoded.subarray(i, i + 0x8000));
  }
  return { dataBase64: btoa(bin), bytes: encoded.length, encoded };
}

const SHA256_HEX_RE = /^[0-9a-f]{64}$/i;

/** Lowercase 64-hex SHA-256 of `bytes`, or '' when SubtleCrypto is unavailable (e.g. plain http). */
export async function sha256Hex(bytes: Uint8Array): Promise<string> {
  if (!globalThis.crypto?.subtle) return '';
  try {
    const digest = await globalThis.crypto.subtle.digest('SHA-256', bytes as BufferSource);
    return Array.from(new Uint8Array(digest), (b) => b.toString(16).padStart(2, '0')).join('');
  } catch {
    return '';
  }
}

export function utf8ToBase64(text: string): string {
  return utf8ToBase64WithBytes(text).dataBase64;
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

/** True when an upload error means we did not get a clear answer from the project server (so the file may have landed). */
export function isAmbiguousUploadError(e: unknown): boolean {
  const { code, message = '', status } = (e ?? {}) as { code?: string; message?: string; status?: number };
  if (code && [
    'sourceExists', 'noFreeName', 'projectLimit', 'documentLimit', 'imageLimit',
    'diary_tainted_external_refused', 'storageLoginRejected', 'storageForbidden', 'storageThrottled',
  ].includes(code)) {
    return false;
  }
  if (typeof status === 'number' && status >= 400 && status < 500) return false;
  if (status === 502 || status === 504 || status === 0) return true;
  if (status === undefined) {
    return OFFLINE_ERROR_RE.test(message)
      || /upload connection failed|upload timed out|invalid upload response|did not answer in time|aborted due to timeout/i.test(message);
  }
  return false;
}

/** Returns the single translated fatal batch sentence when the project itself cannot accept any further files
 *  (project gone 404, project full projectLimit/documentLimit, or not allowed 401/403), else null. */
export function fatalProjectUploadProblem(e: unknown): string | null {
  const { code, message = '', status } = (e ?? {}) as { code?: string; message?: string; status?: number };
  if (code === 'projectLimit' || code === 'documentLimit' || /at most \d+ (?:uploaded )?(?:sources|documents)|source limit|file limit|too many (?:files|sources)|maximum.*sources/i.test(message)) {
    return t('projects.storageCopy.errProjectFull');
  }
  if (status === 404 || /no such project|project not found/i.test(message)) {
    return t('projects.storageCopy.errProjectGone');
  }
  if (status === 401 || status === 403) {
    return t('projects.storageCopy.errProjectNotAllowed');
  }
  return null;
}

/** Plain translated wording for a failed POST /api/projects/:id/upload (every sentence through v2 i18n; blames project, not storage). */
export function projectSaveProblem(e: unknown): string {
  const fatal = fatalProjectUploadProblem(e);
  if (fatal) return fatal;
  const { code, message = '', status } = (e ?? {}) as { code?: string; message?: string; status?: number };
  if (code === 'noFreeName') return t('projects.storageCopy.errNoFreeName');
  if (code === 'diary_tainted_external_refused') return t('projects.storageCopy.errDiaryLock');
  if (code === 'storageLoginRejected') return t('projects.storageCopy.errSignIn');
  if (code === 'storageForbidden') return t('projects.storageCopy.errNoPermission');
  if (code === 'storageThrottled') return t('projects.storageCopy.errThrottled');
  if (code === 'storageTimeout') return t('projects.storageCopy.errTimeout');
  if (code === 'storageUnreachable') return t('projects.storageCopy.errUnreachable');
  if (status === 413 || /larger than the \d+ MB limit/i.test(message)) return t('projects.storageCopy.errTooLarge');
  if (status === 429 || status === 503) return t('projects.storageCopy.errBusy');
  if (/upload timed out|did not answer in time|aborted due to timeout/i.test(message)) return t('projects.storageCopy.errProjectTimeout');
  if (OFFLINE_ERROR_RE.test(message) || /upload connection failed/i.test(message)) return t('projects.storageCopy.errProjectUnreachable');
  if (isAmbiguousUploadError(e)) return t('projects.storageCopy.errUploadUnknown');
  return t('projects.storageCopy.errSaveFailed');
}

export interface StoragePickItem { path: string; name: string }
export interface PendingUnknownCheck {
  path: string;
  askedName: string;
  baseName: string;
  expectedBytes: number;
  expectedSha256: string;
  truncated: boolean;
}
export interface CopiedFileOutcome { path: string; originalName: string; savedName: string; renamed: boolean; truncated: boolean }
export interface UnknownFileOutcome { path: string; originalName: string; askedName: string; reason: string; pending: PendingUnknownCheck }
export interface FailedFileOutcome { path: string; originalName: string; reason: string }
export interface CopyBatchResult {
  copied: CopiedFileOutcome[];
  unknown: UnknownFileOutcome[];
  notCopied: FailedFileOutcome[];
  stopped: boolean;
  batchError?: string;
}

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

export type ProjectSnapshot = Pick<Project, 'id' | 'files' | 'projectFolder'>;

/** Verifies whether an own uploaded file in `freshProject` matches the asked name (case-insensitively), exact byte size,
 *  AND exact 64-hex SHA-256 (`attachment.id`). Returns:
 *  - `{ status: 'match', name }` ONLY when `expectedSha256` and `attachment.id` are both 64-hex and identical;
 *  - `{ status: 'unverifiable' }` when a file exists at `askedName` but content identity cannot be proven (no `crypto.subtle`
 *    over plain http, or `attachment.id` is missing / not 64 hex chars) -> caller keeps "Status unclear", never "Copied";
 *  - `{ status: 'none' }` when no matching file exists, or every file at `askedName` has a different 64-hex SHA-256. */
export function verifyProjectUploadMatch(
  freshProject: ProjectSnapshot | null,
  askedName: string,
  expectedBytes: number,
  expectedSha256: string,
  knownBefore: ReadonlySet<string>,
): { status: 'match'; name: string } | { status: 'unverifiable' } | { status: 'none' } {
  if (!freshProject) return { status: 'none' };
  const want = askedName.toLowerCase();
  const candidates = (freshProject.files || []).filter((f: ProjectFile) => {
    if (f.source && f.source !== freshProject.projectFolder) return false;
    const base = f.name.split('/').pop() || f.name;
    if (base.toLowerCase() !== want) return false;
    if (knownBefore.has(base.toLowerCase())) return false;
    return true;
  });
  if (candidates.length === 0) return { status: 'none' };

  const haveLocalHash = SHA256_HEX_RE.test(expectedSha256);
  const wantHash = expectedSha256.toLowerCase();
  let sawUnverifiable = false;

  for (let i = candidates.length - 1; i >= 0; i--) {
    const f = candidates[i];
    const id = typeof f.attachment?.id === 'string' ? f.attachment.id.trim() : '';
    const haveRemoteHash = SHA256_HEX_RE.test(id);
    if (!haveLocalHash || !haveRemoteHash) {
      sawUnverifiable = true;
      continue;
    }
    if (id.toLowerCase() === wantHash && typeof f.attachment?.bytes === 'number' && f.attachment.bytes === expectedBytes) {
      const base = f.name.split('/').pop() || f.name;
      return { status: 'match', name: stripUnsafeNameChars(base).trim() || base };
    }
  }
  return sawUnverifiable ? { status: 'unverifiable' } : { status: 'none' };
}

/** Convenience wrapper returning the verified name only when name, byte size, and 64-hex SHA-256 all match. */
export function findMatchingProjectUpload(
  freshProject: ProjectSnapshot | null,
  askedName: string,
  expectedBytes: number,
  expectedSha256: string,
  knownBefore: ReadonlySet<string>,
): string | null {
  const check = verifyProjectUploadMatch(freshProject, askedName, expectedBytes, expectedSha256, knownBefore);
  return check.status === 'match' ? check.name : null;
}

class CopyAbortedError extends Error {
  constructor() {
    super('copy aborted');
  }
}

/**
 * Copies selected files sequentially from connected storage into a project via additive POST /api/projects/:id/upload
 * (uploadProjectFile + uploadUnderFreeName).
 * - Never sends the project's full file list back.
 * - Checks `signal?.aborted` before EVERY request, including between uploadUnderFreeName retry attempts, and marks
 *   `stopped: true` even when Stop was pressed during the last file.
 * - Ambiguous upload failures reload the project to check whether the file landed under the asked name & size; if
 *   still unconfirmed, reports them as `unknown` (not `failed`) and remembers them so "Try again" checks first and
 *   never uploads a duplicate copy.
 * - Fatal project errors (gone 404, full projectLimit/documentLimit, not allowed 401/403) end the batch immediately
 *   with one sentence and list all remaining files as not copied.
 */
export async function copyStorageFilesToProject({
  project,
  selected,
  readFile,
  uploadFile,
  loadProject,
  pendingChecks,
  onProgress,
  signal,
}: {
  project: ProjectSnapshot;
  selected: readonly StoragePickItem[];
  readFile: (path: string) => Promise<StorageFilePreview>;
  uploadFile: StorageProjectUploader;
  loadProject?: () => Promise<ProjectSnapshot | null>;
  pendingChecks?: ReadonlyMap<string, PendingUnknownCheck>;
  onProgress?: (index: number, total: number, name: string) => void;
  signal?: AbortSignal;
}): Promise<CopyBatchResult> {
  const copied: CopiedFileOutcome[] = [];
  const unknown: UnknownFileOutcome[] = [];
  const notCopied: FailedFileOutcome[] = [];
  let stopped = false;
  let batchError: string | undefined;

  let currentProject: ProjectSnapshot = project;
  let takenEntries = uploadTakenNames(currentProject);

  // On "Try again" (or whenever pending unknown uploads exist), reload the project FIRST so files that already
  // landed on the server are recognized as copied without ever uploading a duplicate.
  let preCheckFailed = false;
  if (loadProject && pendingChecks && pendingChecks.size > 0) {
    if (signal?.aborted) return { copied, unknown, notCopied, stopped: true };
    try {
      const fresh = await loadProject();
      if (fresh) {
        currentProject = fresh;
        takenEntries = uploadTakenNames(fresh);
      }
    } catch {
      preCheckFailed = true;
    }
  }

  for (let i = 0; i < selected.length; i++) {
    if (signal?.aborted) {
      stopped = true;
      break;
    }
    const item = selected[i];
    const displayOriginal = stripUnsafeNameChars(item.name).trim() || 'file.txt';
    onProgress?.(i, selected.length, displayOriginal);

    // If this file previously had an ambiguous upload outcome, verify whether it already landed before re-uploading.
    const prior = pendingChecks?.get(item.path);
    if (prior) {
      if (preCheckFailed) {
        unknown.push({
          path: item.path,
          originalName: displayOriginal,
          askedName: prior.askedName,
          reason: t('projects.storageCopy.errUploadUnknown'),
          pending: prior,
        });
        continue;
      }
      const check = verifyProjectUploadMatch(
        currentProject,
        prior.askedName,
        prior.expectedBytes,
        prior.expectedSha256,
        new Set(),
      );
      if (check.status === 'match') {
        takenEntries.push({ name: check.name });
        copied.push({
          path: item.path,
          originalName: displayOriginal,
          savedName: check.name,
          renamed: check.name.toLowerCase() !== prior.baseName.toLowerCase(),
          truncated: prior.truncated,
        });
        continue;
      }
      if (check.status === 'unverifiable') {
        unknown.push({
          path: item.path,
          originalName: displayOriginal,
          askedName: prior.askedName,
          reason: t('projects.storageCopy.errUploadUnknown'),
          pending: prior,
        });
        continue;
      }
    }

    if (signal?.aborted) {
      stopped = true;
      break;
    }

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
    const rawName = preview.name || item.name;
    const firstPartTag = t('projects.storageCopy.firstPartTag');
    const baseName = formatProjectFileName(rawName, { truncated, firstPartTag });

    // Snapshot names already in the project BEFORE this file's upload attempt, for ambiguous-outcome verification.
    const knownBefore = new Set(takenEntries.map((entry) => entry.name.toLowerCase()));
    const takenForFile = [...takenEntries];
    if (knownBefore.has(baseName.toLowerCase())) takenForFile.push({ name: baseName });
    for (let n = 2; n <= 100; n++) {
      const probe = formatProjectFileName(rawName, { truncated, copyNumber: n, firstPartTag });
      if (knownBefore.has(probe.toLowerCase())) takenForFile.push({ name: probe });
    }

    const textContent = preview.content ?? '';
    const { dataBase64, bytes: expectedBytes, encoded } = utf8ToBase64WithBytes(textContent);
    const expectedSha256 = await sha256Hex(encoded);
    let lastAskedName = baseName;
    let uploaded: { name: string; result: StorageProjectUploadResult };

    try {
      uploaded = await uploadUnderFreeName(baseName, takenForFile, async (candidate) => {
        if (signal?.aborted) throw new CopyAbortedError();
        // Only treat a trailing " (N)" as a collision copyNumber when uploadUnderFreeName actually added it
        // after a collision (candidate !== baseName); names like "budget (2026).csv" or "notes (2).md" stay untouched.
        let copyNumber: number | undefined;
        if (candidate !== baseName) {
          const { stem } = splitFileName(candidate);
          const numMatch = /\s\((\d+)\)$/.exec(stem);
          if (numMatch) copyNumber = Number(numMatch[1]);
        }
        const fitted = formatProjectFileName(rawName, { truncated, copyNumber, firstPartTag });
        lastAskedName = fitted;
        return uploadFile(project.id, { name: fitted, dataBase64 });
      });
    } catch (e) {
      if (e instanceof CopyAbortedError) {
        stopped = true;
        break;
      }

      // Fatal project error (gone 404, full projectLimit/documentLimit, not allowed 401/403): stop batch immediately.
      const fatal = fatalProjectUploadProblem(e);
      if (fatal) {
        batchError = fatal;
        for (let j = i; j < selected.length; j++) {
          const rem = selected[j];
          const remName = stripUnsafeNameChars(rem.name).trim() || 'file.txt';
          notCopied.push({ path: rem.path, originalName: remName, reason: fatal });
        }
        break;
      }

      // Ambiguous upload failure (timeout, dropped connection, invalid response, 502/504): reload project and check SHA-256!
      if (isAmbiguousUploadError(e)) {
        let verifiedName: string | null = null;
        if (loadProject && !signal?.aborted) {
          try {
            const fresh = await loadProject();
            if (fresh) {
              currentProject = fresh;
              takenEntries = uploadTakenNames(fresh);
              verifiedName = findMatchingProjectUpload(fresh, lastAskedName, expectedBytes, expectedSha256, knownBefore);
            }
          } catch {
            // Still unreachable; report as unknown below.
          }
        }
        if (verifiedName) {
          takenEntries.push({ name: verifiedName });
          copied.push({
            path: item.path,
            originalName: displayOriginal,
            savedName: verifiedName,
            renamed: verifiedName.toLowerCase() !== baseName.toLowerCase(),
            truncated,
          });
          continue;
        }
        unknown.push({
          path: item.path,
          originalName: displayOriginal,
          askedName: lastAskedName,
          reason: /timed out|did not answer in time/i.test(String((e as { message?: string } | null)?.message ?? ''))
            ? t('projects.storageCopy.errProjectTimeout')
            : t('projects.storageCopy.errUploadUnknown'),
          pending: {
            path: item.path,
            askedName: lastAskedName,
            baseName,
            expectedBytes,
            expectedSha256,
            truncated,
          },
        });
        continue;
      }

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

  // If Stop was pressed while the last (or only) file was finishing, still report stopped = true.
  if (signal?.aborted) stopped = true;

  return { copied, unknown, notCopied, stopped, ...(batchError ? { batchError } : {}) };
}
