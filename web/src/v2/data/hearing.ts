// Speaking instead of typing, in Novie's box (docs/novie-tab.md, "Speaking"). He taps, the page listens, he taps again, and what he said stands in the box, where
// he reads it and sends it himself. Nothing here ever sends a message.
//
// - The microphone opens with his press only. It is let go with the second press, after two minutes, when the page is hidden, and with Cancel. Leaving the page,
//   a lock and a sign-out let go of it and throw away what was heard.
// - The sound is plain samples made here (lib/plain-sound.ts) and goes to his own machine through the tab's own address. The browser's own speech recognition is
//   never used: it can send the sound to its maker.
// - Sound and text are in this page's memory only: no storage, no log.
import { LONGEST_S, RATE, plainSound } from '../lib/plain-sound';

/** Why nothing was written down. The first five happen before a word was heard. */
export type HearWhy = 'refused' | 'reload' | 'none' | 'in_use' | 'cannot' | 'nothing' | 'too_long' | 'busy' | 'no_room' | 'away' | 'broken';
export interface HearState { at: 'off' | 'asking' | 'listening' | 'writing'; seconds: number; why: HearWhy | null }

/** A microphone that is open. */
export interface Ear {
  rate: number;
  /** Lets go of the microphone at once and gives what was heard. */
  stop: () => Promise<Float32Array[]>;
  /** Lets go of it and forgets. */
  drop: () => void;
}
export interface HearDeps {
  /** `ended`: the device took the microphone away (a call, a cable). */
  open: (ended: () => void) => Promise<Ear>;
  now: () => number;
  every: (fn: () => void, ms: number) => () => void;
}

export class NoEar extends Error {
  constructor(readonly why: HearWhy) { super(why); }
}

/** Under a third of a second nobody has said anything. */
const SHORTEST_BYTES = Math.round(RATE * 0.3) * 2;
const OFF: HearState = { at: 'off', seconds: 0, why: null };

/** What the listening service calls her: it knows the word, not the name. Whole words only, and only this one. */
export const herName = (text: string): string => text.replace(/[\p{L}\p{N}_]+/gu, (word) => (word === 'Novi' ? 'Novie' : word));

/** `heard` put into `text` where the cursor is, with a space where two words would run into each other. `end` is where the cursor goes. */
export function putIn(text: string, from: number, to: number, heard: string): { text: string; end: number } {
  const before = text.slice(0, from), after = text.slice(to);
  const lead = before && !/\s$/.test(before) ? ' ' : '';
  const tail = after && !/^[\s.,;:!?)\]}]/.test(after) ? ' ' : '';
  return { text: before + lead + heard + tail + after, end: (before + lead + heard).length };
}

export type Heard = { text: string } | { why: HearWhy } | null;

export class Hearing {
  private state: HearState = OFF;
  private readonly listeners = new Set<() => void>();
  private ear: Ear | null = null;
  private stopClock = () => {};
  private away: AbortController | null = null;
  /** Every press that begins has a number; whatever belongs to an older one is thrown away. */
  private turn = 0;

  /** `write` takes the sound to his machine; null when the answer no longer matters. `put` puts the words into the box. */
  constructor(private readonly write: (sound: Uint8Array<ArrayBuffer>, signal: AbortSignal) => Promise<Heard>, private readonly put: (text: string) => void, private readonly deps: HearDeps = realDeps) {}

  subscribe = (fn: () => void): (() => void) => { this.listeners.add(fn); return () => { this.listeners.delete(fn); }; };
  snapshot = (): HearState => this.state;
  private set(next: HearState): void { this.state = next; for (const fn of [...this.listeners]) fn(); }

  async start(): Promise<void> {
    if (this.state.at !== 'off') return;
    const turn = this.turn += 1;
    this.set({ ...OFF, at: 'asking' });
    try {
      const ear = await this.deps.open(() => { if (turn === this.turn) void this.finish(); });
      // He pressed Cancel, or left, while the browser was still asking him.
      if (turn !== this.turn) { ear.drop(); return; }
      this.ear = ear;
      const since = this.deps.now();
      this.set({ ...OFF, at: 'listening' });
      this.stopClock = this.deps.every(() => {
        const seconds = Math.floor((this.deps.now() - since) / 1000);
        if (seconds >= LONGEST_S) void this.finish();
        else if (seconds !== this.state.seconds) this.set({ ...this.state, seconds });
      }, 200);
    } catch (e) {
      if (turn === this.turn) this.set({ ...OFF, why: e instanceof NoEar ? e.why : 'cannot' });
    }
  }

  /** The page is out of sight: what was heard is written down, and a microphone the browser is still asking about stays shut. */
  hidden(): void { if (this.state.at === 'asking') this.cancel(); else void this.finish(); }

  /** The second press: the microphone is let go, and what was heard is written down. */
  async finish(): Promise<void> {
    const ear = this.ear;
    if (this.state.at !== 'listening' || !ear) return;
    const turn = this.turn;
    this.ear = null;
    this.stopClock();
    this.set({ ...this.state, at: 'writing' });
    const away = this.away = new AbortController();
    let heard: Heard;
    try {
      const sound = plainSound(await ear.stop(), ear.rate);
      if (turn !== this.turn) return;
      heard = sound.length < SHORTEST_BYTES ? { why: 'nothing' } : await this.write(sound, away.signal);
    } catch { heard = { why: 'broken' }; }
    if (turn !== this.turn) return;
    this.away = null;
    const text = heard && 'text' in heard ? herName(heard.text.trim()) : '';
    this.set({ ...OFF, why: !heard || text ? null : 'why' in heard ? heard.why : 'nothing' });
    if (text) this.put(text);
  }

  /** Lets go of the microphone and throws everything away. */
  cancel(): void {
    this.turn += 1;
    this.stopClock();
    this.ear?.drop();
    this.ear = null;
    this.away?.abort();
    this.away = null;
    if (this.state !== OFF) this.set(OFF);
  }
}

// ── The real microphone ───────────────────────────────────────────────────────────────────────

const WORKLET = '/plain-sound-worklet.js';
/** The audio thread gives its last piece in a few milliseconds. On a phone that has just been locked it may not run any more. */
const LAST_PIECE_MS = 500;

/** The page was loaded without leave for the microphone (he signed in after it was): only a reload helps, no setting of his does. */
function pageMayNot(): boolean {
  const page = document as Document & { permissionsPolicy?: Policy; featurePolicy?: Policy };
  return (page.permissionsPolicy ?? page.featurePolicy)?.allowsFeature?.('microphone') === false;
}
interface Policy { allowsFeature?: (name: string) => boolean }

const WHY: Record<string, HearWhy> = { NotAllowedError: 'refused', SecurityError: 'refused', NotFoundError: 'none', OverconstrainedError: 'none', NotReadableError: 'in_use', AbortError: 'in_use' };

async function openMicrophone(ended: () => void): Promise<Ear> {
  if (!navigator.mediaDevices?.getUserMedia || typeof AudioContext === 'undefined' || typeof AudioWorkletNode === 'undefined') throw new NoEar('cannot');
  if (pageMayNot()) throw new NoEar('reload');
  let stream: MediaStream;
  try {
    stream = await navigator.mediaDevices.getUserMedia({ audio: { channelCount: 1, echoCancellation: true, noiseSuppression: true, autoGainControl: true } });
  } catch (e) { throw new NoEar(WHY[(e as { name?: string } | null)?.name ?? ''] ?? 'cannot'); }
  const letGo = () => { for (const track of stream.getTracks()) { track.onended = null; track.stop(); } };
  let context: AudioContext | null = null;
  try {
    const ctx = context = new AudioContext();
    await ctx.audioWorklet.addModule(WORKLET);
    await ctx.resume();
    const from = ctx.createMediaStreamSource(stream);
    const node = new AudioWorkletNode(ctx, 'plain-sound', { numberOfInputs: 1, numberOfOutputs: 1 });
    const pieces: Float32Array[] = [];
    let last = () => {};
    node.port.onmessage = (e: MessageEvent<Float32Array | null>) => { if (e.data) pieces.push(e.data); else last(); };
    from.connect(node);
    node.connect(ctx.destination); // silent: it only keeps the audio thread at work
    for (const track of stream.getTracks()) track.onended = ended;
    ctx.onstatechange = () => { if (ctx.state !== 'running') ended(); };
    const close = () => { ctx.onstatechange = null; from.disconnect(); node.disconnect(); void ctx.close().catch(() => {}); };
    return {
      rate: ctx.sampleRate,
      stop: async () => {
        ctx.onstatechange = null;
        const all = new Promise<void>((done) => { last = done; setTimeout(done, LAST_PIECE_MS); });
        node.port.postMessage('stop');
        letGo();
        await all;
        close();
        return pieces;
      },
      drop: () => { letGo(); node.port.onmessage = null; pieces.length = 0; close(); },
    };
  } catch {
    letGo();
    void context?.close().catch(() => {});
    throw new NoEar('cannot');
  }
}

const realDeps: HearDeps = {
  open: openMicrophone,
  now: () => performance.now(),
  every: (fn, ms) => { const timer = setInterval(fn, ms); return () => clearInterval(timer); },
};
