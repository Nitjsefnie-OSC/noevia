// Pure rules for the Diary's storage health and the "copy my old Diary into Noevia" offer (parity row E5). No React and no
// network. Classic's rules (src/components/DiaryStorageStatus.tsx, src/diary-storage-poll.ts) are followed: the status read
// is GET /api/diary/storage-status, the import is POST /api/diary/storage-import (first without a body to look, then with the
// fingerprint it returned to copy), and the offer is only for an old Diary kept on the server's own disk.

import { sizeText } from './upload-words';
import { t, tPlural } from '../i18n';
import '../i18n/diary';

export type Backup = 'not_configured' | 'pending' | 'failed' | 'complete';
export interface StorageStatus { mode: 'managed' | 'legacy'; backup: Backup; lastBackedUp: number | null; error?: string }

/** A status read that answers slower than this is called slow. */
export const SLOW_MS = 3000;

/** The status the server sent, or null when it does not look like one (a bad answer counts as "could not check"). */
export function readStatus(value: unknown): StorageStatus | null {
  const v = (value && typeof value === 'object' ? value : null) as Record<string, unknown> | null;
  if (!v || (v.mode !== 'managed' && v.mode !== 'legacy')) return null;
  const backup: Backup = v.backup === 'pending' || v.backup === 'failed' || v.backup === 'complete' ? v.backup : 'not_configured';
  return { mode: v.mode, backup, lastBackedUp: typeof v.lastBackedUp === 'number' && v.lastBackedUp > 0 ? v.lastBackedUp : null, error: typeof v.error === 'string' ? v.error : undefined };
}

export type Health =
  | { state: 'checking' }
  | { state: 'ok'; status: StorageStatus }
  | { state: 'slow'; status: StorageStatus }
  | { state: 'down' };

/** Names the health from one read: no status means the read failed; a read that took too long is slow. */
export function healthOf(status: StorageStatus | null, ms: number): Health {
  if (!status) return { state: 'down' };
  return ms > SLOW_MS ? { state: 'slow', status } : { state: 'ok', status };
}

export interface Notice { tone: 'warn' | 'danger'; title: string; body: string; hint: string }

/** What the banner over the Diary says, or null when there is nothing to warn about. Plain words; no route names, no codes. */
export function storageNotice(h: Health): Notice | null {
  if (h.state === 'down') {
    return {
      tone: 'danger',
      title: t('diary.st.down.title'),
      body: t('diary.st.down.body'),
      hint: t('diary.st.down.hint'),
    };
  }
  if (h.state === 'slow') {
    return {
      tone: 'warn',
      title: t('diary.st.slow.title'),
      body: t('diary.st.slow.body'),
      hint: t('diary.st.slow.hint'),
    };
  }
  if (h.state === 'ok' && h.status.mode === 'managed' && h.status.backup === 'failed') {
    return {
      tone: 'warn',
      title: t('diary.st.backupBad.title'),
      body: t('diary.st.backupBad.body'),
      hint: t('diary.st.backupBad.hint'),
    };
  }
  return null;
}

/** One line about the backup, for the storage card. */
export function backupLine(s: StorageStatus): string {
  if (s.backup === 'pending') return t('diary.st.backup.pending');
  if (s.backup === 'failed') return t('diary.st.backup.failed');
  if (s.backup === 'complete') return t('diary.st.backup.complete');
  return t('diary.st.backup.none');
}

/** The old-Diary copy is offered only while the Diary still uses its original storage AND that storage is the server's own disk. A Diary
 *  that already lives on connected Nextcloud, WebDAV or S3 storage is never offered a copy (classic #1443). */
export function showsImportOffer(mode: StorageStatus['mode'] | null | undefined, kind: string | null | undefined): boolean {
  return mode === 'legacy' && kind === 'local';
}

/** The one rule for the Diary's Sharing entry. The server shares files only from a Diary on its own disk; one kept in the person's own storage (Nextcloud,
 *  WebDAV, S3) is opened with that storage's app, so the entry is hidden. What already has access is then listed in Settings > Devices. null: the storage could not be read, so it is not known. */
export const sharingHidden = (kind: string | null | undefined): boolean | null => (kind ? kind !== 'local' : null);

export interface ImportPreview { fingerprint: string; fileCount: number; bytes: number; files: { path: string; bytes: number }[] }

/** The preview as the server sent it, or null when it does not look like one. */
export function readPreview(value: unknown): ImportPreview | null {
  const v = (value && typeof value === 'object' ? value : null) as Record<string, unknown> | null;
  if (!v || typeof v.fingerprint !== 'string' || !v.fingerprint || typeof v.fileCount !== 'number' || typeof v.bytes !== 'number' || !Array.isArray(v.files)) return null;
  const files = v.files.flatMap((f) => {
    const r = (f && typeof f === 'object' ? f : null) as Record<string, unknown> | null;
    return r && typeof r.path === 'string' ? [{ path: r.path, bytes: typeof r.bytes === 'number' ? r.bytes : 0 }] : [];
  });
  return { fingerprint: v.fingerprint, fileCount: v.fileCount, bytes: v.bytes, files };
}

export const filesText = (n: number): string => tPlural('diary.st.files', n);

/** What the confirm box says before anything is copied: the consequence in plain words. */
export function importConsequence(p: ImportPreview): string {
  return t('diary.st.importConsequence', { files: filesText(p.fileCount), size: sizeText(p.bytes) });
}
