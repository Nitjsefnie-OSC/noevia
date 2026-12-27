// Pure rules for the v2 Projects screen (parity group "Projects", docs/qa/v2-parity-matrix-2026-11-29.md D1, D3 to D7).
// Plain TypeScript with no React, so tests/client/v2-projects.test.cjs loads it directly. Limits and wording of the
// server's answers come from the same modules classic uses (sources.ts, project-files.ts, source-status.ts,
// folder-import.ts); this file only turns them into plain words for a person who is not an expert.
import type { Project, ProjectFile } from '../../shared/types';
import { projectImageUrl } from '../../shared/api';
import { searchText } from '../../shared/sidebar-search';
import { uploadLimit } from '../../shared/sources';
import '../i18n/projects';
import { t, tPlural } from '../i18n';
import { attachmentReason, isUnreadableSource, sourceCounts } from '../../shared/source-status';
import { FOLDER_IMPORT_DEFAULTS, sourceDisplayPath, type SkippedItem } from '../../shared/folder-import';


// ── Instructions and memory ────────────────────────────────────────────────────────────────────

/** True when the text box holds something other than what is saved (line endings and a trailing newline do not count). */
export function isDirty(saved: string | undefined, draft: string): boolean {
  const norm = (s: string | undefined) => (s ?? '').replace(/\r\n/g, '\n').replace(/\s+$/, '');
  return norm(saved) !== norm(draft);
}

/** One remembered fact per line, the way classic edits them; blank lines and padding are dropped. */
export function parseMemory(text: string): string[] {
  return text.split(/\r?\n/).map((line) => line.trim()).filter(Boolean);
}
export const memoryText = (memories: readonly string[] | undefined): string => (memories ?? []).join('\n');
export const memoryWithout = (memories: readonly string[] | undefined, index: number): string[] => (memories ?? []).filter((_, i) => i !== index);

// ── Library: yours and archived ────────────────────────────────────────────────────────────────

export interface Library { active: Project[]; archived: Project[] }
export type ProjectSort = 'recent' | 'name' | 'chats';

/** Pinned first, then sorted by recent activity, name, or chat count. A search matches the name and the description. */
export function splitProjects(projects: readonly Project[], query = '', sort: ProjectSort = 'recent'): Library {
  const q = searchText(query.trim());
  const match = (p: Project) => !q || searchText(p.name).includes(q) || searchText(p.goal || '').includes(q);
  const byMode = (a: Project, b: Project) => {
    if (sort === 'name') return a.name.localeCompare(b.name) || (b.updatedAt || 0) - (a.updatedAt || 0);
    if (sort === 'chats') return (b.chats?.length || 0) - (a.chats?.length || 0) || (b.updatedAt || 0) - (a.updatedAt || 0) || a.name.localeCompare(b.name);
    return (b.updatedAt || 0) - (a.updatedAt || 0) || a.name.localeCompare(b.name);
  };
  const order = (a: Project, b: Project) => Number(!!b.pinned) - Number(!!a.pinned) || byMode(a, b);
  const mine = projects.filter(match);
  return { active: mine.filter((p) => !p.archived).sort(order), archived: mine.filter((p) => !!p.archived).sort(order) };
}

export const archivePatch = (archived: boolean): { archived: boolean } => ({ archived });
export const pinPatch = (pinned: boolean): { pinned: boolean } => ({ pinned });

// ── Files ──────────────────────────────────────────────────────────────────────────────────────

export { fileProblem, sizeText, stageText, uploadFailureMessage, uploadOutcome } from './upload-words';
import { sizeText } from './upload-words';

export type FileAction = 'delete' | 'remove' | 'none';
export interface FileRow {
  key: string;
  /** Path the file has inside its folder, or its bare name. */
  name: string;
  /** What to call it when asking about it. */
  label: string;
  status: string;
  bytes?: number;
  unreadable: boolean;
  /** delete: removes the file from storage. remove: only takes it out of this project. none: comes from a linked folder. */
  action: FileAction;
  /** Server path for delete/remove; for an earlier image upload the picture's id. */
  path: string;
  kind: 'file' | 'image';
  originalHref?: string;
  /** A picture's own address (classic's thumbnail): an image source, or an earlier image upload. */
  imageSrc?: string;
}

/** The short reading status of a file, in plain words. */
export function fileStatus(f: ProjectFile): string {
  if (f.textMissing) return t('projects.status.textMissing');
  if (isUnreadableSource(f)) return attachmentReason(f.attachment) || t('projects.status.noText');
  const d = f.document;
  if (d?.state === 'queued') return t('projects.status.queued');
  if (d?.state === 'failed') return t('projects.status.failed');
  if (d?.state === 'partial') return t('projects.status.partial');
  if (f.attachment?.state === 'vision') return t('projects.status.vision');
  if (f.attachment?.state === 'partial') return attachmentReason(f.attachment) || t('projects.status.partial');
  if (f.attachment?.state === 'stored') return attachmentReason(f.attachment) || t('projects.status.stored');
  return t('projects.status.ready');
}

/** Same rule classic uses: a file in an attached folder may be deleted from storage; a file pasted in with no folder is
 *  only taken out of the project; one reached through a nested path of a linked folder cannot be changed here. */
export function fileAction(project: Pick<Project, 'sourceFolders'>, f: ProjectFile): FileAction {
  if (!f.source) return 'remove';
  const deletable = !!f.attachment || (project.sourceFolders || []).some((d) => f.name.startsWith(`${d}/`) && !f.name.slice(d.length + 1).includes('/'));
  return deletable ? 'delete' : 'none';
}

export function fileRows(project: Project): { rows: FileRow[]; readable: number; unreadable: number } {
  const base = (f: ProjectFile): FileRow => {
    const shown = sourceDisplayPath(f, project.projectFolder);
    return {
      key: f.name,
      name: shown,
      label: shown.split('/').pop() || shown,
      status: fileStatus(f),
      bytes: f.attachment?.bytes,
      unreadable: isUnreadableSource(f),
      action: fileAction(project, f),
      path: f.name,
      kind: 'file',
      originalHref: f.attachment || f.document?.byteHash
        ? `/api/projects/${encodeURIComponent(project.id)}/${f.attachment ? 'uploads' : 'documents'}/original?name=${encodeURIComponent(f.name)}`
        : undefined,
      imageSrc: f.attachment?.assetId ? projectImageUrl(project.id, f.attachment.assetId) : undefined,
    };
  };
  const earlierImages: FileRow[] = (project.assets || []).filter((a) => !a.sourceName).map((a) => ({
    key: `image:${a.id}`, name: a.name, label: a.name, status: t('projects.status.earlierPicture'), bytes: a.bytes, unreadable: false, action: 'remove', path: a.id, kind: 'image', imageSrc: projectImageUrl(project.id, a.id),
  }));
  const rows = [...(project.files || []).map(base), ...earlierImages];
  const counts = sourceCounts(project);
  return { rows, readable: counts.counted, unreadable: counts.notReadable };
}

/** The confirm text before a file goes. */
export function deleteCopy(row: Pick<FileRow, 'label' | 'action'>): { title: string; body: string; button: string } {
  return row.action === 'delete'
    ? { title: t('projects.file.deleteTitle', { label: row.label }), body: t('projects.file.deleteBody'), button: t('projects.file.deleteButton') }
    : { title: t('projects.file.removeTitle', { label: row.label }), body: t('projects.file.removeBody'), button: t('projects.file.removeButton') };
}

// ── Folder import ──────────────────────────────────────────────────────────────────────────────

export interface FolderResult { added: number; updated: number; unchanged: number; failed: number; skipped: SkippedItem[]; limits: typeof FOLDER_IMPORT_DEFAULTS }

/** One sentence for the end of a folder import. */
export function folderSummary(r: Pick<FolderResult, 'added' | 'updated' | 'unchanged' | 'failed' | 'skipped'>): string {
  const parts = [
    r.added && tPlural('projects.folder.added', r.added),
    r.updated && tPlural('projects.folder.updated', r.updated),
    r.unchanged && tPlural('projects.folder.unchanged', r.unchanged),
    r.skipped.length && tPlural('projects.folder.left', r.skipped.length),
    r.failed && tPlural('projects.folder.failed', r.failed),
  ].filter(Boolean);
  return parts.length ? t('projects.folder.imported', { parts: parts.join(t('projects.folder.sep')) }) : t('projects.folder.nothing');
}

/** Why one item was left out of a folder import, in plain words. */
export function skipText(s: SkippedItem, limits: FolderResult['limits'] = FOLDER_IMPORT_DEFAULTS): string {
  switch (s.code) {
    case 'failed': return s.reason || t('projects.file.addFailed');
    case 'fileLimit': return t('projects.skip.fileLimit', { max: limits.maxFiles });
    case 'sizeLimit': return t('projects.skip.sizeLimit', { size: sizeText(limits.maxBytes) });
    case 'projectLimit': return t('projects.skip.projectLimit', { max: s.max ?? limits.projectSources });
    case 'documentLimit': return t('projects.skip.documentLimit', { max: s.max ?? limits.projectDocuments });
    case 'imageLimit': return t('projects.skip.imageLimit', { max: s.max ?? limits.projectImages });
    case 'system': return t('projects.skip.system');
    case 'hidden': return t('projects.skip.hidden');
    case 'unsupported': return t('projects.skip.unsupported');
    case 'invalidPath': return t('projects.skip.invalidPath');
    case 'duplicate': return t('projects.skip.duplicate');
    case 'caseCollision': return t('projects.skip.caseCollision');
    case 'empty': return t('projects.skip.empty');
    case 'tooLarge': return t('projects.skip.tooLarge', { file: sizeText(uploadLimit('x.txt')), pdf: sizeText(uploadLimit('x.pdf')) });
    case 'sizeMismatch': return t('projects.skip.sizeMismatch');
    default: return s.reason || t('projects.skip.left');
  }
}

/** The single line under the add buttons. Figures are the server's own limits (classic's wording, made short). */
export const uploadLimitsNote = (): string => t('projects.limits.upload', { file: sizeText(uploadLimit('x.txt')), pdf: sizeText(uploadLimit('x.pdf')) });
export const folderLimitsNote = (limits: FolderResult['limits'] = FOLDER_IMPORT_DEFAULTS): string => t('projects.limits.folder', { files: limits.maxFiles, size: sizeText(limits.maxBytes) });
