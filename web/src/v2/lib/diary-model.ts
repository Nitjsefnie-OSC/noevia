// Pure rules for writing in the Diary (parity group E: write and save, recovery). No React, no network, and no entry
// text is ever logged here. Saving uses the Diary's own file routes (POST /api/diary/file to read, PUT /api/diary/file to
// write with the version it read), the same ones classic's editor uses (src/diary-workspace.ts readFile / writeFile).
import { dateInText } from '../../shared/diary-data';
import { DIARY_DRAFT_PREFIXES } from '../../shared/diary-draft-keys';
import { formatLongDay } from '../i18n/format';
import { t, tPlural } from '../i18n';
import '../i18n/diary';

/** Where a day's entry lives in the Diary's files: the layout the Diary companion and the Markdown workspace use. */
export const entryPath = (day: string): string => `Entries/${day}.md`;

/** A day id is `YYYY-MM-DD` and a real calendar day. */
export const isDayId = (value: string): boolean => /^\d{4}-\d{2}-\d{2}$/.test(value) && dateInText(value) === value;

/** An entry file split into its date heading and the text a person writes. A file with no date heading keeps `heading: null`
 *  and is written back exactly as it was (nothing is added to a file the person already had). */
export interface EntryParts { heading: string | null; body: string }

/** The first line is a heading that names this day: shown by the screen as the day's title, kept out of the writing box. */
export function splitEntry(content: string | null, day: string): EntryParts {
  if (content === null) return { heading: `# ${day}`, body: '' };
  const normal = content.replace(/\r\n/g, '\n');
  const nl = normal.indexOf('\n');
  const first = nl === -1 ? normal : normal.slice(0, nl);
  if (/^#{1,2} /.test(first) && dateInText(first) === day) {
    return { heading: first, body: (nl === -1 ? '' : normal.slice(nl + 1)).replace(/^\n+/, '') };
  }
  return { heading: null, body: normal };
}

/** Puts the heading back above the text. An empty body with no heading is an empty file. */
export function composeEntry(parts: EntryParts): string {
  const body = parts.body.replace(/\r\n/g, '\n').replace(/\s+$/, '');
  if (!parts.heading) return body ? `${body}\n` : '';
  return body ? `${parts.heading}\n\n${body}\n` : `${parts.heading}\n`;
}

/** What the month reader shows for a day: the day's own heading line is its title, so it is not repeated in the text. */
export function dayBody(text: string, day: string): string {
  return splitEntry(text, day).body.replace(/\s+$/, '');
}

/** True when the writing box differs from what was loaded (trailing space and line endings do not count). */
export function isEntryDirty(saved: string, current: string): boolean {
  const tidy = (s: string) => s.replace(/\r\n/g, '\n').replace(/\s+$/, '');
  return tidy(saved) !== tidy(current);
}

// ── Errors ────────────────────────────────────────────────────────────────────────────────────

/** `message` speaks about a day. `file` says the same about a Markdown file; `bare` leaves out the "your text is still here" clause (a new file has no text yet). */
export type SaveFailure =
  | { kind: 'conflict'; message: string; file?: string; bare?: string }
  | { kind: 'unsure'; message: string; file?: string; bare?: string }
  | { kind: 'failed'; message: string; file?: string; bare?: string };

interface Coded { status?: unknown; code?: unknown; retryAfter?: unknown; write?: unknown; saved?: unknown; message?: unknown }

/** Words for a failed save, in plain language. `conflict` means the day changed somewhere else since it was opened;
 *  `unsure` means the Diary could not say whether the change landed (a timeout while storage was down), so the text must
 *  not be treated as lost or as saved; `failed` means nothing was written. Mirrors src/diary-errors.ts diaryErrorText. */
export function saveFailure(e: unknown): SaveFailure {
  const c = (e && typeof e === 'object' ? e : {}) as Coded;
  if (c.status === 409) return { kind: 'conflict', message: t('diary.fail.conflict'), file: t('diary.fail.conflictFile') };
  if (c.code === 'diaryUnavailable') {
    if (c.saved === false || c.write === false) return { kind: 'failed', message: t('diary.fail.unreachable'), bare: t('diary.fail.bare.unreachable') };
    return { kind: 'unsure', message: t('diary.fail.unsure'), file: t('diary.fail.unsureFile'), bare: t('diary.fail.bare.unsure') };
  }
  if (c.code === 'storageLoginRejected') return { kind: 'failed', message: t('diary.fail.login'), bare: t('diary.fail.bare.login') };
  if (c.code === 'storageThrottled') {
    const wait = typeof c.retryAfter === 'number' && c.retryAfter > 0 ? (c.retryAfter >= 120 ? t('diary.fail.waitMinutes', { count: Math.ceil(c.retryAfter / 60) }) : tPlural('diary.fail.waitSeconds', Math.ceil(c.retryAfter))) : t('diary.fail.waitLittle');
    return { kind: 'failed', message: `${t('diary.fail.throttled')} ${wait}`, bare: `${t('diary.fail.bare.throttled')} ${wait}` };
  }
  const m = typeof c.message === 'string' ? c.message.trim() : '';
  const readable = m && m.length <= 160 && !/\/api\/|^stub:|^HTTP \d|^\w*Error:|\bat \S+:\d+/.test(m);
  if (readable && c.status !== undefined) { const said = /[.!?]$/.test(m) ? m : `${m}.`; return { kind: 'failed', message: t('diary.fail.stillHere', { message: said }), bare: said }; }
  return { kind: 'failed', message: t('diary.fail.generic'), file: t('diary.fail.genericFile'), bare: t('diary.fail.bare.generic') };
}

// ── Draft kept across a reload ─────────────────────────────────────────────────────────────────

/** An unsaved entry kept in this tab (sessionStorage), so a reload or a failed save does not lose it. It holds the text
 *  and the file version the text was based on, so a later save still notices if the day changed in between. It is removed
 *  the moment the entry is saved or discarded, and it goes when the tab closes. */
export interface Draft { text: string; version: string | null }

export const draftKey = (userId: string, day: string): string => `${DIARY_DRAFT_PREFIXES.page}${userId}:${day}`;

export function readDraft(store: Pick<Storage, 'getItem'>, userId: string, day: string): Draft | null {
  try {
    const raw = store.getItem(draftKey(userId, day));
    if (!raw) return null;
    const v = JSON.parse(raw) as Partial<Draft>;
    if (typeof v.text !== 'string' || !v.text.trim()) return null;
    return { text: v.text, version: typeof v.version === 'string' ? v.version : null };
  } catch { return null; }
}

/** Never throws: a browser with storage turned off simply keeps no draft. */
export function writeDraft(store: Pick<Storage, 'setItem' | 'removeItem'>, userId: string, day: string, draft: Draft | null): void {
  try {
    if (draft && draft.text.trim()) store.setItem(draftKey(userId, day), JSON.stringify(draft));
    else store.removeItem(draftKey(userId, day));
  } catch { /* storage full or off: the text is still in the box */ }
}

/** The days that have an unsaved draft kept in this tab for this account, newest first. */
export function listDraftDays(store: Pick<Storage, 'getItem' | 'key' | 'length'>, userId: string): string[] {
  const prefix = draftKey(userId, '');
  const days: string[] = [];
  try {
    for (let i = 0; i < store.length; i++) {
      const k = store.key(i);
      if (k && k.startsWith(prefix)) {
        const day = k.slice(prefix.length);
        if (isDayId(day) && readDraft(store, userId, day)) days.push(day);
      }
    }
  } catch { return []; }
  return days.sort((a, b) => b.localeCompare(a));
}

/** The new note being written for a day, not added yet. */
export const composeKey = (userId: string, day: string): string => `${DIARY_DRAFT_PREFIXES.compose}${userId}:${day}`;

/** A note being changed: which one, what stood there when it began, and the words so far. */
export interface NoteEdit { index: number; time: string | null; from: string; text: string }
/** What is kept of note changes that were not saved: the open one, and words set aside because their note changed or another was opened. */
export interface KeptNoteEdit { edit: NoteEdit | null; aside: string }

export const noteEditKey = (userId: string, day: string): string => `${DIARY_DRAFT_PREFIXES.noteEdit}${userId}:${day}`;

/** The words of an edit that are nowhere else yet: none when nothing was changed. */
export const editWords = (e: NoteEdit | null): string => (e && e.text.trim() && e.text.trim() !== e.from ? e.text.trim() : '');

export function readNoteEdit(store: Pick<Storage, 'getItem'>, userId: string, day: string): KeptNoteEdit | null {
  try {
    const v = JSON.parse(store.getItem(noteEditKey(userId, day)) ?? 'null') as { edit?: Partial<NoteEdit> | null; aside?: unknown } | null;
    const e = v?.edit;
    const edit = e && Number.isInteger(e.index) && e.index! >= 0 && (e.time === null || typeof e.time === 'string') && typeof e.from === 'string' && typeof e.text === 'string'
      ? { index: e.index!, time: e.time, from: e.from, text: e.text } : null;
    const aside = typeof v?.aside === 'string' ? v.aside : '';
    return editWords(edit) || aside.trim() ? { edit, aside } : null;
  } catch { return null; }
}

/** Keeps the words while there are any, and removes the key the moment there are none. Never throws. */
export function writeNoteEdit(store: Pick<Storage, 'setItem' | 'removeItem'>, userId: string, day: string, kept: KeptNoteEdit | null): void {
  try {
    if (kept && (editWords(kept.edit) || kept.aside.trim())) store.setItem(noteEditKey(userId, day), JSON.stringify(kept));
    else store.removeItem(noteEditKey(userId, day));
  } catch { /* storage full or off: the words are still on the page */ }
}

/** Words that only the notes of a day show: a half-made change, or a new note not added yet. */
export function hasNoteWords(store: Pick<Storage, 'getItem'>, userId: string, day: string): boolean {
  try { return readNoteEdit(store, userId, day) !== null || !!store.getItem(composeKey(userId, day))?.trim(); } catch { return false; }
}

/** The days with unsaved words of any kind kept in this tab for this account, newest first. */
export function listUnsavedDays(store: Pick<Storage, 'getItem' | 'key' | 'length'>, userId: string): string[] {
  const days = new Set(listDraftDays(store, userId));
  const prefixes = [noteEditKey(userId, ''), composeKey(userId, '')];
  try {
    for (let i = 0; i < store.length; i++) {
      const k = store.key(i);
      const prefix = k && prefixes.find((p) => k.startsWith(p));
      if (!k || !prefix) continue;
      const day = k.slice(prefix.length);
      if (isDayId(day) && hasNoteWords(store, userId, day)) days.add(day);
    }
  } catch { /* what was found so far */ }
  return [...days].sort((a, b) => b.localeCompare(a));
}

/** Discards every unsaved word kept for a day. What is saved is not touched. */
export function forgetDay(store: Pick<Storage, 'setItem' | 'removeItem'>, userId: string, day: string): void {
  writeDraft(store, userId, day, null);
  writeNoteEdit(store, userId, day, null);
  try { store.removeItem(composeKey(userId, day)); } catch { /* storage off */ }
}

/** Folds case and accents, so a search for "cafe" finds "Café". */
const fold = (text: string, locale?: string): string => text.normalize('NFD').replace(/\p{M}/gu, '').toLocaleLowerCase(locale);

/** The words of a month search, folded; empty when there is nothing to search for. */
export function searchWords(query: string, locale?: string): string[] {
  return fold(query, locale).split(/\s+/).filter(Boolean);
}

/** True when a day's text holds every word of the search, in any order. Only text the month already loaded is read. */
export function dayMatches(text: string, words: string[], locale?: string): boolean {
  if (words.length === 0) return true;
  const hay = fold(text, locale);
  return words.every((w) => hay.includes(w));
}

/** The title over the writing box: "Today, Saturday 29 November" or "Friday 28 November 2026". */
export function dayTitle(day: string, today: string, locale?: string): string {
  const d = new Date(`${day}T12:00:00`);
  if (Number.isNaN(d.valueOf())) return day;
  if (day === today) return t('diary.today', { date: formatLongDay(d, false, locale) });
  return formatLongDay(d, true, locale);
}
