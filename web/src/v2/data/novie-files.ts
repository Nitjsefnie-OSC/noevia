// Files and pictures on their way to Novie (novie-tab.ts; server: rs/bins/noevia-server/src/novie_tab.rs, `file`). They leave as soon as he picks them, one
// after the other, and go with the message he sends next. What is in them lives in this page's memory only and goes with the chat; of
// those that are with her the browser keeps id and name, so that they are still in the box after a reload (shared/novie-hints.ts).
import { apiFetch, uploadBytes, UploadRefused } from '../../shared/api';

export const LARGEST = 25 * 1024 * 1024;
export const MOST_FILES = 10;
/** A transfer that broke off goes on by itself this often; her door knows how much it has. */
const TRIES = 4;
const REST_MS = 2000;

/** Why a file didn't go: her door's codes, and what the page finds out by itself. */
export type FileWhy = 'too_large' | 'empty' | 'heic' | 'no_room' | 'no_folder' | 'file_broken' | 'locked' | 'lost' | 'too_old' | 'wrong' | 'gone';
/** `part`: how much of it has gone, 0 to 1. `id`: all of it is with her. `preview`: a small picture of it, made here. */
export interface Attached { key: string; name: string; size: number; part: number; id: string | null; why: FileWhy | null; preview: string | null }
/** `blob`: null when only her door has it, from before a reload or from another device. */
interface Held extends Attached { blob: Blob | null; stop: AbortController | null }

export interface FileDeps {
  /** Sends the bytes and gives the file's id; throws an error with a `code`. */
  upload: (blob: Blob, said: string, progress: (part: number) => void, stop: AbortSignal) => Promise<string>;
  toJpeg: (blob: Blob) => Promise<Blob>;
  preview: (blob: Blob) => Promise<string | null>;
  sha256: (blob: Blob) => Promise<string>;
  /** Her door needn't keep these any more. */
  drop: (ids: string[]) => Promise<void>;
  uuid: () => string;
  rest: (ms: number) => Promise<void>;
}

/** The picture drawn on a canvas no wider or higher than `most`, as JPEG. What the browser can't read throws. */
async function drawn(blob: Blob, most: number): Promise<HTMLCanvasElement> {
  const bitmap = await createImageBitmap(blob, { imageOrientation: 'from-image' });
  try {
    const by = Math.min(1, most / Math.max(bitmap.width, bitmap.height));
    const canvas = document.createElement('canvas');
    canvas.width = Math.max(1, Math.round(bitmap.width * by));
    canvas.height = Math.max(1, Math.round(bitmap.height * by));
    const pen = canvas.getContext('2d');
    if (!pen) throw new Error('no canvas');
    pen.fillStyle = 'white';
    pen.fillRect(0, 0, canvas.width, canvas.height);
    pen.drawImage(bitmap, 0, 0, canvas.width, canvas.height);
    return canvas;
  } finally { bitmap.close(); }
}

export const realFileDeps: FileDeps = {
  upload: async (blob, said, progress, stop) => {
    const answer = await uploadBytes('/api/novie-tab/file', { 'x-novie-file': said }, blob, progress, stop) as { file?: unknown };
    if (typeof answer.file !== 'string') throw new UploadRefused('wrong');
    return answer.file;
  },
  toJpeg: async (blob) => {
    // Safari reads HEIC; the others don't, and then it throws. 8192 is as large as every browser's canvas goes.
    const canvas = await drawn(blob, 8192);
    return new Promise((good, bad) => { canvas.toBlob((b) => (b ? good(b) : bad(new Error('no jpeg'))), 'image/jpeg', 0.9); });
  },
  preview: async (blob) => { try { return (await drawn(blob, 480)).toDataURL('image/jpeg', 0.7); } catch { return null; } },
  sha256: async (blob) => [...new Uint8Array(await crypto.subtle.digest('SHA-256', await blob.arrayBuffer()))].map((b) => b.toString(16).padStart(2, '0')).join(''),
  drop: async (ids) => { await apiFetch('/api/novie-tab/drop', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ files: ids }) }); },
  uuid: () => crypto.randomUUID(),
  rest: (ms) => new Promise((r) => { setTimeout(r, ms); }),
};

const HEIC = /\.(heic|heif)$/i;
const MOST_NAME = 255;
// Matches rs/bins/noevia-server/src/novie_tab/door.rs `is_invisible`, plus control chars and U+2028/U+2029.
const BAD_NAME_CHARS = /[\p{Cc}\u00ad\u061c\u180e\u200b-\u200f\u2028-\u202e\u2060-\u206f\ufeff\ufff9-\ufffb\u{e0000}-\u{e007f}]/gu;
/** Keeps a clean basename with no slashes, `..`, bidi/invisible controls, at most 255 code points (preserving an extension). */
export function cleanFileName(raw: string, extOverride?: string): string {
  const base = raw.split(/[\\/]/).pop() ?? '';
  const plain = base.replace(BAD_NAME_CHARS, '').replace(/\.{2,}/g, '.').trim();
  const safe = !plain || plain === '.' ? 'file' : plain;
  const dot = extOverride ? -1 : safe.lastIndexOf('.');
  const hasExt = extOverride !== undefined || (dot > 0 && safe.length - dot <= 16);
  const ext = extOverride ?? (hasExt ? safe.slice(dot) : '');
  const stemBase = extOverride !== undefined ? safe : (hasExt ? safe.slice(0, dot) : safe);
  const stem = (ext.startsWith('.') ? stemBase.replace(/\.+$/, '') : stemBase) || 'file';
  const maxStem = Math.max(1, MOST_NAME - Array.from(ext).length);
  const stemChars = Array.from(stem);
  const shortStem = stemChars.length > maxStem ? stemChars.slice(0, maxStem).join('').trimEnd().replace(/\.+$/, '') || 'file' : stem;
  const final = Array.from((shortStem + ext).trim()).slice(0, MOST_NAME).join('');
  return !final || final === '.' || final.includes('..') ? `file${ext}` : final;
}
export const isHeic = (f: { name: string; type?: string }): boolean => HEIC.test(f.name) || /^image\/hei[cf]/i.test(f.type ?? '');
const CODES: Record<string, FileWhy> = { too_large: 'too_large', no_room: 'no_room', no_folder: 'no_folder', file_broken: 'file_broken', locked: 'locked', lost: 'lost', unfinished: 'lost', away: 'lost', bad_request: 'wrong' };

/** One that is with her already. */
export const withHer = (f: { file: string; name: string; size: number }): Held => ({ key: f.file, name: f.name, size: f.size, part: 1, id: f.file, why: null, preview: null, blob: null, stop: null });

export class NovieFiles {
  /** Her door keeps files by their ids, gives them back, and can be told to drop them. */
  drops = false;
  private held: Held[] = [];
  private closed = false;
  private line: Promise<void> = Promise.resolve();
  private kept = new Set<string>();
  /** `keep`: what has come into the box and what has left it, of those that are with her. */
  constructor(private readonly tell: (files: Attached[]) => void, private readonly deps: FileDeps = realFileDeps, private readonly keep: (come: Attached[], gone: string[]) => void = () => {}) {}

  private put(): void {
    if (this.closed) return;
    const there = this.held.filter((h) => h.id !== null), now = new Set(there.map((h) => h.id!));
    this.keep(there.filter((h) => !this.kept.has(h.id!)), [...this.kept].filter((id) => !now.has(id)));
    this.kept = now;
    this.tell(this.held.map(({ blob: _, stop: __, ...shown }) => shown));
  }
  /** They stood in the box before a reload. */
  restore(files: { file: string; name: string; size: number }[]): void { if (files.length) { this.held = files.map(withHer); this.kept = new Set(files.map((f) => f.file)); this.put(); } }
  /** This door can't take any. */
  clear(): void { if (!this.held.length) return; for (const h of this.held) h.stop?.abort(); this.held = []; this.put(); }
  private change(h: Held, next: Partial<Held>): void { Object.assign(h, next); this.put(); }
  get count(): number { return this.held.length; }

  /** Takes what fits; says whether all of it did. */
  add(files: File[]): boolean {
    if (this.closed) return true;
    // Chosen again: it takes the place of the one she no longer has.
    const again = new Set(files.map((f) => f.name));
    this.held = this.held.filter((h) => h.why !== 'gone' || !again.has(h.name));
    const room = files.slice(0, Math.max(0, MOST_FILES - this.held.length));
    for (const file of room) {
      const h: Held = { key: this.deps.uuid(), name: cleanFileName(file.name || 'file'), size: file.size, part: 0, id: null, why: null, preview: null, blob: file, stop: null };
      this.held.push(h);
      this.start(h, isHeic(file));
    }
    this.put();
    return room.length === files.length;
  }
  private start(h: Held, heic = false): void { this.line = this.line.then(() => this.carry(h, heic)).catch(() => {}); }

  private async carry(h: Held, heic: boolean): Promise<void> {
    const gone = () => this.closed || !this.held.includes(h);
    if (gone() || !h.blob) return;
    let { blob } = h;
    if (heic) {
      // Her eyes don't read HEIC, and her door would take it for an ordinary file.
      try { blob = await this.deps.toJpeg(blob); this.change(h, { blob, size: blob.size, name: cleanFileName(h.name.replace(HEIC, ''), '.jpg') }); } catch { this.change(h, { why: 'heic' }); return; }
    }
    if (h.size === 0) { this.change(h, { why: 'empty' }); return; }
    if (h.size > LARGEST) { this.change(h, { why: 'too_large' }); return; }
    if (!h.preview && /^image\/(png|jpeg|gif|webp)$/.test(blob.type)) { const preview = await this.deps.preview(blob); if (preview) this.change(h, { preview }); }
    const sha256 = await this.deps.sha256(blob);
    let broken = false;
    for (let n = 1; !gone(); n += 1) {
      const stop = h.stop = new AbortController();
      try {
        const id = await this.deps.upload(blob, new URLSearchParams({ name: h.name, size: String(h.size), sha256 }).toString(), (part) => { if (!gone()) this.change(h, { part: Math.min(part, 0.99) }); }, stop.signal);
        if (!gone()) this.change(h, { id, part: 1, stop: null });
        return;
      } catch (e) {
        if (gone()) return;
        const why = CODES[(e as { code?: string }).code ?? 'lost'] ?? 'wrong';
        // What broke off goes on by itself; what arrived as something else goes once more from the start.
        if (n < TRIES && (why === 'lost' || (why === 'file_broken' && !broken))) { broken ||= why === 'file_broken'; await this.deps.rest(REST_MS); continue; }
        this.change(h, { why, stop: null });
        return;
      }
    }
  }

  remove(key: string): void {
    const h = this.held.find((x) => x.key === key);
    this.held = this.held.filter((x) => x !== h);
    h?.stop?.abort();
    if (h?.id && this.drops) void this.deps.drop([h.id]).catch(() => {}); // after a day her door does it by itself
    this.put();
  }
  /** Tries one again that didn't go. */
  retry(key: string): void {
    const h = this.held.find((x) => x.key === key);
    if (!h?.why || h.why === 'heic' || !h.blob) return;
    this.change(h, { why: null, part: 0 });
    this.start(h);
  }
  /** Everything is with her, so a message can go. */
  get ready(): boolean { return this.held.every((h) => h.id !== null); }
  /** They go with a message now. */
  take(): Held[] { const all = this.held; this.held = []; this.put(); return all; }
  /** The message came back, and its files with it. `spent`: her door no longer has them. The ones this page has go once more; the others he has to choose again. */
  giveBack(files: Held[], spent: boolean): void {
    if (this.closed || !files.length) return;
    this.held = [...files, ...this.held].slice(0, MOST_FILES);
    if (spent) for (const h of files) { if (this.held.includes(h)) { Object.assign(h, { id: null, part: 0, why: h.blob ? null : 'gone' }); if (h.blob) this.start(h); } }
    this.put();
  }
  close(): void { if (!this.closed) this.keep([], [...this.kept]); this.closed = true; for (const h of this.held) h.stop?.abort(); this.held = []; }
}
export type { Held };
