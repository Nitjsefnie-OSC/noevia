// Pure rules for files and pictures attached to a chat message in v2 (parity matrix C10). Plain TypeScript, no React,
// so tests/client/v2-chat-attach.test.cjs loads it directly. The limits are classic's own: the per-file size
// (sources.ts uploadLimit, through the Projects screen's fileProblem), at most 12 pictures per message with the
// newest kept (turn-images.ts), and the names a message shows (attached-files.ts).
import { addAttachedNames } from '../../shared/attached-files';
import { TURN_IMAGE_CAP, turnImageIdsToSend } from '../../shared/turn-images';
import { fileProblem } from './upload-words';
import '../i18n/chat';
import { t } from '../i18n';

/** One file saved for the next message: the name it was stored under, where, and its picture id when it is one. */
export interface Attached { name: string; path: string; image: boolean; assetId?: string; previewUrl?: string }

/** Why this file cannot be attached, in words for a person, or null. An empty file has nothing to read. */
export function attachIssue(file: { name: string; size: number }): string | null {
  if (file.size === 0) return `${file.name} is empty, so there is nothing to attach.`;
  return fileProblem(file);
}

const IMAGE_NAME = /\.(png|jpe?g|gif|webp|bmp|avif|heic|heif)$/i;
export const looksLikeImage = (file: { name: string; type?: string }): boolean => /^image\//i.test(file.type || '') || IMAGE_NAME.test(file.name);

const SAFE_PREVIEW_MIMES = new Set(['image/png', 'image/jpeg', 'image/gif', 'image/webp', 'image/bmp', 'image/avif']);
const EXT_TO_PREVIEW_MIME: Record<string, string> = {
  png: 'image/png',
  jpg: 'image/jpeg',
  jpeg: 'image/jpeg',
  gif: 'image/gif',
  webp: 'image/webp',
  bmp: 'image/bmp',
  avif: 'image/avif',
};

/** Safe raster `data:` URL for a composer image thumbnail (compatible with `img-src 'self' data:` CSP; never SVG). */
export function imagePreviewDataUrl(file: { name: string; type?: string }, dataBase64: string): string | undefined {
  if (!dataBase64) return undefined;
  const rawType = (file.type || '').split(';')[0].trim().toLowerCase();
  const ext = (file.name.split('.').pop() || '').toLowerCase();
  const mime = SAFE_PREVIEW_MIMES.has(rawType) ? rawType : EXT_TO_PREVIEW_MIME[ext];
  return mime ? `data:${mime};base64,${dataBase64}` : undefined;
}

/** A picture pasted from the clipboard is always called "image.png"; give it a name that tells two of them apart. */
export function pastedName(file: { name: string; type?: string }, now: Date = new Date()): string {
  const generic = !file.name || /^image\.\w+$/i.test(file.name);
  if (!generic) return file.name;
  const ext = ((file.type || '').split('/')[1] || 'png').replace('jpeg', 'jpg').replace(/[^a-z0-9]/gi, '') || 'png';
  const p = (n: number) => String(n).padStart(2, '0');
  return `Pasted image ${now.getFullYear()}-${p(now.getMonth() + 1)}-${p(now.getDate())} ${p(now.getHours())}.${p(now.getMinutes())}.${p(now.getSeconds())}.${ext}`;
}

/** The files on a paste (a screenshot, a copied file). Text on the clipboard is left alone: the list is empty then. */
export function clipboardFiles(data: { items?: ArrayLike<{ kind: string; getAsFile: () => File | null }> | null } | null | undefined): File[] {
  const out: File[] = [];
  for (const item of Array.from(data?.items ?? [])) {
    if (item.kind !== 'file') continue;
    const file = item.getAsFile();
    if (file) out.push(file);
  }
  return out;
}

/** Add one saved file to the next message. A name is shown once, so the same file added twice is one chip. */
export function withAttached(list: readonly Attached[], item: Attached): Attached[] {
  return list.some((a) => a.name === item.name) ? list.map((a) => (a.name === item.name ? item : a)) : [...list, item];
}

export const withoutAttached = (list: readonly Attached[], name: string): Attached[] => list.filter((a) => a.name !== name);

/** What travels with the message: the names (shown on it) and the picture ids the model is asked to look at.
 *  At most 12 pictures go; when there are more, the newest are the ones sent (classic's rule). */
export function turnOf(list: readonly Attached[]): { files: string[]; turnImageIds: string[] } {
  return { files: addAttachedNames([], list.map((a) => a.name)), turnImageIds: turnImageIdsToSend(list.map((a) => a.assetId)) };
}

/** Plain note when more pictures are attached than the assistant will look at. */
export function pictureCapNote(list: readonly Attached[]): string | null {
  const pictures = list.filter((a) => a.assetId).length;
  return pictures > TURN_IMAGE_CAP ? t('chat.attach.cap', { count: TURN_IMAGE_CAP }) : null;
}

/** The line under the chips telling where the files went. */
export function attachWhere(inProject: string | null): string {
  return inProject ? t('chat.attach.savedInProject', { project: inProject }) : t('chat.attach.savedWithChat');
}

/** What removing a chip does, in words. */
export function removeHint(inProject: boolean, name: string): string {
  return inProject ? t('chat.attach.leaveOut', { name }) : t('chat.attach.remove', { name });
}
