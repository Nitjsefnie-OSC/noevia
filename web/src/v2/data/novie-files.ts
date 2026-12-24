// Files and pictures on their way to Novie (novie-tab.ts; server: rs/bins/noevia-server/src/novie_tab.rs, `file`). They leave as soon as he picks them, one
// after the other, and go with the message he sends next. They live in this page's memory only and go with the chat.
import { uploadBytes, UploadRefused } from '../../shared/api';

export const LARGEST = 25 * 1024 * 1024;
export const MOST_FILES = 10;
/** A transfer that broke off goes on by itself this often; her door knows how much it has. */
const TRIES = 4;
const REST_MS = 2000;

/** Why a file didn't go: her door's codes, and what the page finds out by itself. */
export type FileWhy = 'too_large' | 'empty' | 'heic' | 'no_room' | 'no_folder' | 'file_broken' | 'locked' | 'lost' | 'too_old' | 'wrong';
/** `part`: how much of it has gone, 0 to 1. `id`: all of it is with her. `preview`: a small picture of it, made here. */
export interface Attached { key: string; name: string; size: number; part: number; id: string | null; why: FileWhy | null; preview: string | null }
interface Held extends Attached { blob: Blob; stop: AbortController | null }

export interface FileDeps {
  /** Sends the bytes and gives the file's id; throws an error with a `code`. */
  upload: (blob: Blob, said: string, progress: (part: number) => void, stop: AbortSignal) => Promise<string>;
  toJpeg: (blob: Blob) => Promise<Blob>;
  preview: (blob: Blob) => Promise<string | null>;
  sha256: (blob: Blob) => Promise<string>;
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
    pen.fillStyle = '#fff';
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
  uuid: () => crypto.randomUUID(),
  rest: (ms) => new Promise((r) => { setTimeout(r, ms); }),
};

const HEIC = /\.(heic|heif)$/i;
export const isHeic = (f: { name: string; type?: string }): boolean => HEIC.test(f.name) || /^image\/hei[cf]/i.test(f.type ?? '');
const CODES: Record<string, FileWhy> = { too_large: 'too_large', no_room: 'no_room', no_folder: 'no_folder', file_broken: 'file_broken', locked: 'locked', lost: 'lost', unfinished: 'lost', away: 'lost', bad_request: 'too_old' };

export class NovieFiles {
  private held: Held[] = [];
  private closed = false;
  private line: Promise<void> = Promise.resolve();
  constructor(private readonly tell: (files: Attached[]) => void, private readonly deps: FileDeps = realFileDeps) {}

  private put(): void { if (!this.closed) this.tell(this.held.map(({ blob: _, stop: __, ...shown }) => shown)); }
  private change(h: Held, next: Partial<Held>): void { Object.assign(h, next); this.put(); }
  get count(): number { return this.held.length; }

  /** Takes what fits; says whether all of it did. */
  add(files: File[]): boolean {
    if (this.closed) return true;
    const room = files.slice(0, Math.max(0, MOST_FILES - this.held.length));
    for (const file of room) {
      const h: Held = { key: this.deps.uuid(), name: file.name || 'file', size: file.size, part: 0, id: null, why: null, preview: null, blob: file, stop: null };
      this.held.push(h);
      this.start(h, isHeic(file));
    }
    this.put();
    return room.length === files.length;
  }
  private start(h: Held, heic = false): void { this.line = this.line.then(() => this.carry(h, heic)).catch(() => {}); }

  private async carry(h: Held, heic: boolean): Promise<void> {
    const gone = () => this.closed || !this.held.includes(h);
    if (gone()) return;
    if (heic) {
      // Her eyes don't read HEIC, and her door would take it for an ordinary file.
      try { const blob = await this.deps.toJpeg(h.blob); this.change(h, { blob, size: blob.size, name: h.name.replace(HEIC, '') + '.jpg' }); } catch { this.change(h, { why: 'heic' }); return; }
    }
    if (h.size === 0) { this.change(h, { why: 'empty' }); return; }
    if (h.size > LARGEST) { this.change(h, { why: 'too_large' }); return; }
    if (!h.preview && /^image\/(png|jpeg|gif|webp)$/.test(h.blob.type)) { const preview = await this.deps.preview(h.blob); if (preview) this.change(h, { preview }); }
    const sha256 = await this.deps.sha256(h.blob);
    let broken = false;
    for (let n = 1; !gone(); n += 1) {
      const stop = h.stop = new AbortController();
      try {
        const id = await this.deps.upload(h.blob, new URLSearchParams({ name: h.name, size: String(h.size), sha256 }).toString(), (part) => { if (!gone()) this.change(h, { part: Math.min(part, 0.99) }); }, stop.signal);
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
    this.put();
  }
  /** Tries one again that didn't go. */
  retry(key: string): void {
    const h = this.held.find((x) => x.key === key);
    if (!h?.why || h.why === 'heic') return;
    this.change(h, { why: null, part: 0 });
    this.start(h);
  }
  /** Everything is with her, so a message can go. */
  get ready(): boolean { return this.held.every((h) => h.id !== null); }
  /** They go with a message now. */
  take(): Held[] { const all = this.held; this.held = []; this.put(); return all; }
  /** The message came back, and its files with it. `spent`: her door no longer has them, so they go once more. */
  giveBack(files: Held[], spent: boolean): void {
    if (this.closed || !files.length) return;
    this.held = [...files, ...this.held].slice(0, MOST_FILES);
    if (spent) for (const h of files) { if (this.held.includes(h)) { Object.assign(h, { id: null, part: 0, why: null }); this.start(h); } }
    this.put();
  }
  close(): void { this.closed = true; for (const h of this.held) h.stop?.abort(); this.held = []; }
}
export type { Held };
