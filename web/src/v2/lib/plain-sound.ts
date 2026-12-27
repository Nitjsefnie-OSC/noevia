// Sound as the listening service takes it, and in no other form: 16 kHz, one channel, 16 bit, little-endian, no header (docs/novie-tab.md). The page makes it from
// the microphone's raw samples, so no program on a server ever has to read a sound format that came from a browser.

export const RATE = 16_000;
/** Two minutes. The page stops listening then; the server refuses more. */
export const LONGEST_S = 120;
export const LONGEST_BYTES = LONGEST_S * RATE * 2;

/** Zero crossings of the filter on each side, and how much of the band below 8 kHz it keeps. Speech needs no more. */
const CROSSINGS = 12;
const KEPT = 0.92;

const gcd = (a: number, b: number): number => (b ? gcd(b, a % b) : a);

/**
 * The samples at 16 kHz. What lies above 8 kHz is filtered out first (a windowed sinc); without that it would come back as a hiss among the words. The rates of
 * real devices (48000, 44100, 24000) need only a few different sets of weights, worked out once per call.
 */
export function resample(samples: Float32Array, rate: number): Float32Array {
  const from = Math.round(rate);
  if (from === RATE) return samples;
  const step = from / RATE;
  const cut = Math.min(1, RATE / from) * KEPT;
  const half = Math.ceil(CROSSINGS / cut);
  const phases = RATE / gcd(from, RATE);
  const weights: Float32Array[] = [];
  for (let phase = 0; phase < phases; phase += 1) {
    const offset = ((phase * from) % RATE) / RATE;
    const set = new Float32Array(2 * half);
    let sum = 0;
    for (let k = 0; k < set.length; k += 1) {
      const x = k - half + 1 - offset;
      const near = Math.abs(x) < 1e-9 ? cut : Math.sin(Math.PI * cut * x) / (Math.PI * x);
      const window = 0.5 + 0.5 * Math.cos((Math.PI * x) / (half + 1));
      set[k] = near * window;
      sum += set[k]!;
    }
    for (let k = 0; k < set.length; k += 1) set[k] = set[k]! / sum;
    weights.push(set);
  }
  const out = new Float32Array(Math.floor(samples.length / step));
  for (let n = 0; n < out.length; n += 1) {
    const first = Math.floor((n * from) / RATE) - half + 1;
    const set = weights[n % phases]!;
    let value = 0;
    for (let k = 0; k < set.length; k += 1) value += (samples[first + k] ?? 0) * set[k]!;
    out[n] = value;
  }
  return out;
}

/** The pieces from the audio thread as the service takes them, two minutes at most. */
export function plainSound(pieces: readonly Float32Array[], rate: number): Uint8Array<ArrayBuffer> {
  const whole = new Float32Array(pieces.reduce((n, p) => n + p.length, 0));
  let at = 0;
  for (const piece of pieces) { whole.set(piece, at); at += piece.length; }
  const sound = resample(whole, rate);
  const count = Math.min(sound.length, LONGEST_BYTES / 2);
  const bytes = new Uint8Array(count * 2);
  const view = new DataView(bytes.buffer);
  for (let i = 0; i < count; i += 1) {
    const v = Math.max(-1, Math.min(1, sound[i]!));
    view.setInt16(i * 2, Math.round(v < 0 ? v * 0x8000 : v * 0x7fff), true);
  }
  return bytes;
}
