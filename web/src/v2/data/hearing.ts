// Speaking instead of typing, in Novie's box (docs/novie-tab.md, "Speaking"). He taps, the page listens, he taps again, and what he said stands in the box, where
// he reads it and sends it himself. Nothing here ever sends a message.
//
// - The microphone opens with his press only. It is let go with the second press, after two minutes, when the page is hidden, and with Cancel. Leaving the page,
//   a lock and a sign-out let go of it and throw away what was heard.
// - Every one of these works from the first moment, also while the browser still asks him or the sound file is still on its way: each press has one signal, and that
//   signal shuts whatever is open by then (`openMicrophone`, `close`). The page says "off" only after that has run.
// - The sound is plain samples made here (lib/plain-sound.ts) and goes to his own machine through the tab's own address. The browser's own speech recognition is
//   never used: it can send the sound to its maker.
// - Sound and text are in this page's memory only: no storage, no log.
import { LONGEST_S, RATE, plainSound } from '../lib/plain-sound';

/** Why nothing was written down. The first six happen before a word was heard. */
export type HearWhy = 'refused' | 'not_ready' | 'reload' | 'none' | 'in_use' | 'cannot' | 'nothing' | 'too_long' | 'busy' | 'no_room' | 'away' | 'broken';
export interface HearState { at: 'off' | 'asking' | 'listening' | 'writing'; seconds: number; why: HearWhy | null }

/** A microphone that is open. The signal it was opened with shuts it. */
export interface Ear {
  rate: number;
  /** Lets go of the microphone at once, within the call, and gives what was heard. */
  stop: () => Promise<Float32Array[]>;
}
export interface HearDeps {
  /** `ended`: the device took the microphone away (a call, a cable). `gone`: he doesn't want it any more. Whatever step the opening is in, everything that is open
   *  is shut within the abort itself, and what the browser gives afterwards is shut as it comes. */
  open: (ended: () => void, gone: AbortSignal) => Promise<Ear>;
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
  /** Shuts the microphone of the press that is under way. */
  private mic: AbortController | null = null;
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
    const mic = this.mic = new AbortController();
    this.set({ ...OFF, at: 'asking' });
    try {
      const ear = await this.deps.open(() => { if (turn === this.turn) void this.finish(); }, mic.signal);
      // He pressed Cancel, or left, meanwhile: it has been shut already.
      if (turn !== this.turn) return;
      this.ear = ear;
      const since = this.deps.now();
      this.set({ ...OFF, at: 'listening' });
      this.stopClock = this.deps.every(() => {
        const seconds = Math.floor((this.deps.now() - since) / 1000);
        if (seconds >= LONGEST_S) void this.finish();
        else if (seconds !== this.state.seconds) this.set({ ...this.state, seconds });
      }, 200);
    } catch (e) {
      mic.abort();
      if (turn === this.turn) this.set({ ...OFF, why: e instanceof NoEar ? e.why : 'cannot' });
    }
  }

  /** The page is out of sight, or its button is needed for something else: what was heard is written down, and a microphone that isn't ready yet is shut. */
  hidden(): void { if (this.state.at === 'asking') this.cancel(); else void this.finish(); }

  /** The second press: the microphone is let go, and what was heard is written down. */
  async finish(): Promise<void> {
    const ear = this.ear;
    if (this.state.at !== 'listening' || !ear) return;
    const turn = this.turn, mic = this.mic;
    this.ear = null;
    this.stopClock();
    // Let go first, then said: the call itself stops the microphone.
    const pieces = ear.stop();
    pieces.catch(() => {});
    const away = this.away = new AbortController();
    this.set({ ...this.state, at: 'writing' });
    let heard: Heard;
    try {
      let sound: Uint8Array<ArrayBuffer>;
      try { sound = plainSound(await pieces, ear.rate); } finally { mic?.abort(); }
      if (turn !== this.turn) return;
      heard = sound.length < SHORTEST_BYTES ? { why: 'nothing' } : await this.write(sound, away.signal);
    } catch { heard = { why: 'broken' }; }
    if (turn !== this.turn) return;
    this.away = null;
    const text = heard && 'text' in heard ? herName(heard.text.trim()) : '';
    this.set({ ...OFF, why: !heard || text ? null : 'why' in heard ? heard.why : 'nothing' });
    if (text) this.put(text);
  }

  /** Lets go of the microphone, in whatever step it is, and throws everything away. "Off" is said last. */
  cancel(): void {
    this.turn += 1;
    this.stopClock();
    this.mic?.abort();
    this.mic = null;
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

/** How long the sound file and the audio thread may take once the microphone is open (tests shorten it). */
export const READY = { ms: 10_000 };

async function openMicrophone(ended: () => void, gone: AbortSignal): Promise<Ear> {
  if (!navigator.mediaDevices?.getUserMedia || typeof AudioContext === 'undefined' || typeof AudioWorkletNode === 'undefined') throw new NoEar('cannot');
  if (pageMayNot()) throw new NoEar('reload');
  let stream: MediaStream | null = null, ctx: AudioContext | null = null, from: AudioNode | null = null, node: AudioWorkletNode | null = null;
  const letGo = () => { for (const track of stream?.getTracks() ?? []) { track.onended = null; try { track.stop(); } catch { /* the next one all the same */ } } };
  // The one way out, whatever is open by then. Running it again does no harm.
  const close = () => {
    letGo();
    if (node) node.port.onmessage = null;
    for (const n of [from, node]) { try { n?.disconnect(); } catch { /* not connected yet */ } }
    if (ctx) { ctx.onstatechange = null; if (ctx.state !== 'closed') void ctx.close().catch(() => {}); }
  };
  gone.addEventListener('abort', close);
  let taken = () => {};
  /** Waits for a step, but no longer than he wants it, the device has it, or it may take. */
  const step = async <T>(work: Promise<T>): Promise<T> => {
    let off = () => {};
    const no = new Promise<never>((_, refuse) => {
      const say = () => refuse(new NoEar('not_ready')), timer = setTimeout(say, READY.ms);
      gone.addEventListener('abort', say);
      taken = say;
      off = () => { clearTimeout(timer); gone.removeEventListener('abort', say); };
    });
    try { return await Promise.race([work, no]); } finally { off(); }
  };
  const wanted = () => { if (gone.aborted) throw new NoEar('not_ready'); };
  try {
    try {
      // As long as he likes: it is he who is asked. A yes that comes after he has gone is shut below, before anything else happens.
      stream = await navigator.mediaDevices.getUserMedia({ audio: { channelCount: 1, echoCancellation: true, noiseSuppression: true, autoGainControl: true } });
    } catch (e) { throw new NoEar(WHY[(e as { name?: string } | null)?.name ?? ''] ?? 'cannot'); }
    wanted();
    for (const track of stream.getTracks()) track.onended = () => taken();
    const audio = ctx = new AudioContext();
    await step(audio.audioWorklet.addModule(WORKLET));
    wanted();
    await step(audio.resume());
    wanted();
    from = audio.createMediaStreamSource(stream);
    const last = node = new AudioWorkletNode(audio, 'plain-sound', { numberOfInputs: 1, numberOfOutputs: 1 });
    const pieces: Float32Array[] = [];
    let all = () => {};
    last.port.onmessage = (e: MessageEvent<Float32Array | null>) => { if (e.data) pieces.push(e.data); else all(); };
    from.connect(last);
    last.connect(audio.destination); // silent: it only keeps the audio thread at work
    for (const track of stream.getTracks()) track.onended = ended;
    audio.onstatechange = () => { if (audio.state !== 'running') ended(); };
    return {
      rate: audio.sampleRate,
      stop: async () => {
        audio.onstatechange = null;
        const over = new Promise<void>((done) => { all = done; setTimeout(done, LAST_PIECE_MS); });
        last.port.postMessage('stop');
        letGo();
        await over;
        close();
        return pieces;
      },
    };
  } catch (e) {
    close();
    throw e instanceof NoEar ? e : new NoEar('cannot');
  }
}

const realDeps: HearDeps = {
  open: openMicrophone,
  now: () => performance.now(),
  every: (fn, ms) => { const timer = setInterval(fn, ms); return () => clearInterval(timer); },
};
