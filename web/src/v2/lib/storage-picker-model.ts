// Pure rules for copying single text files from connected storage into a project (POST /api/integrations/storage/file
// then POST /api/projects/:id/config). Read-only on storage: nothing in storage is ever overwritten or deleted.
// Existing project files are never overwritten either: duplicates get a numbered copy within the server's 200-unit cap.
import type { StorageBrowseEntry, StorageFilePreview } from '../../shared/api';
import type { Project } from '../../shared/types';
import '../i18n/projects';
import { t } from '../i18n';

/** Extensions the server's POST /api/integrations/storage/file accepts (rs/crates/server-storage-reads/src/protocol.rs). */
export const SUPPORTED_STORAGE_EXTS: readonly string[] = [
  '.txt', '.md', '.markdown', '.json', '.csv', '.yml', '.yaml',
  '.ts', '.tsx', '.js', '.jsx', '.py', '.sh', '.html', '.css',
];

/** Server cap on project file names in POST /api/projects/:id/config (rs/crates/server-projects/src/config.rs). */
export const MAX_PROJECT_FILE_NAME = 200;

export function extensionOf(name: string): string {
  const base = name.split(/[/\\]/).pop() || name;
  const dot = base.lastIndexOf('.');
  return dot > 0 ? base.slice(dot).toLowerCase() : '';
}

export function isSupportedStorageFile(entry: Pick<StorageBrowseEntry, 'name' | 'ext' | 'isDir'>): boolean {
  if (entry.isDir) return false;
  const ext = (entry.ext || extensionOf(entry.name)).toLowerCase();
  return SUPPORTED_STORAGE_EXTS.includes(ext);
}

/** Returns a unique project file name within 200 UTF-16 units so the server never truncates two long names into one. */
export function uniqueProjectFileName(rawName: string, taken: readonly string[]): string {
  const clean = (rawName.split(/[/\\]/).pop() || rawName).replace(/[\x00-\x1f\x7f]/g, '').trim() || 'file.txt';
  const dot = clean.lastIndexOf('.');
  const hasExt = dot > 0 && clean.length - dot <= 20;
  const ext = hasExt ? clean.slice(dot) : '';
  const stem = hasExt ? clean.slice(0, dot) : clean;
  const fit = (suffix: string) => {
    const budget = Math.max(1, MAX_PROJECT_FILE_NAME - suffix.length - ext.length);
    return `${stem.slice(0, budget)}${suffix}${ext}`;
  };
  const used = new Set(taken);
  const first = fit('');
  if (!used.has(first)) return first;
  for (let n = 2; ; n++) {
    const candidate = fit(` (${n})`);
    if (!used.has(candidate)) return candidate;
  }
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
  if (status === 400) return t('projects.storageCopy.errBadPath');
  return t('projects.storageCopy.errReadFailed');
}

/** Plain wording for a failed POST /api/projects/:id/config save while copying a storage file. */
export function projectSaveProblem(e: unknown): string {
  const status = (e as { status?: number } | null)?.status;
  if (status === 413) return t('projects.storageCopy.errTooLarge');
  if (status === 403) return t('projects.storageCopy.errNoPermission');
  if (status === 404) return t('projects.storageCopy.errProjectGone');
  if (status === 503) return t('projects.storageCopy.errBusy');
  return t('projects.storageCopy.errSaveFailed');
}

export interface StoragePickItem { path: string; name: string }
export interface CopiedFileOutcome { path: string; originalName: string; savedName: string; renamed: boolean; truncated: boolean }
export interface FailedFileOutcome { path: string; originalName: string; reason: string }
export interface CopyBatchResult { copied: CopiedFileOutcome[]; notCopied: FailedFileOutcome[] }

/**
 * Copies selected files sequentially from connected storage into a project.
 * Each file is saved right after it is read so a failure halfway through keeps earlier files in the project
 * and reports exactly which files are in and which are not.
 */
export async function copyStorageFilesToProject({
  project,
  selected,
  readFile,
  saveFiles,
  onProgress,
}: {
  project: Pick<Project, 'id' | 'files'>;
  selected: readonly StoragePickItem[];
  readFile: (path: string) => Promise<StorageFilePreview>;
  saveFiles: (projectId: string, files: { name: string; content?: string }[]) => Promise<unknown>;
  onProgress?: (index: number, total: number, name: string) => void;
}): Promise<CopyBatchResult> {
  // Existing own uploads are sent by name only so the server keeps their stored text/documents/attachments intact;
  // folder-derived files (f.source) are always preserved by the server independently.
  const ownFiles: { name: string; content?: string }[] = (project.files || [])
    .filter((f) => !f.source)
    .map((f) => ({ name: f.name }));
  const taken: string[] = (project.files || []).map((f) => f.name);
  const copied: CopiedFileOutcome[] = [];
  const notCopied: FailedFileOutcome[] = [];

  for (let i = 0; i < selected.length; i++) {
    const item = selected[i];
    onProgress?.(i, selected.length, item.name);
    let preview: StorageFilePreview;
    try {
      preview = await readFile(item.path);
    } catch (e) {
      notCopied.push({ path: item.path, originalName: item.name, reason: storageReadProblem(e) });
      continue;
    }
    const baseName = (preview.name || item.name).trim() || item.name;
    const savedName = uniqueProjectFileName(baseName, taken);
    try {
      await saveFiles(project.id, [...ownFiles, { name: savedName, content: preview.content }]);
    } catch (e) {
      notCopied.push({ path: item.path, originalName: item.name, reason: projectSaveProblem(e) });
      continue;
    }
    ownFiles.push({ name: savedName });
    taken.push(savedName);
    copied.push({
      path: item.path,
      originalName: item.name,
      savedName,
      renamed: savedName !== baseName,
      truncated: preview.truncated === true,
    });
  }

  return { copied, notCopied };
}
