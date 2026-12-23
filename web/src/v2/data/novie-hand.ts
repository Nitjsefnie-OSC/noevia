// Taking over Novie's computer and giving it back: the page's half. The program on her computer asks for the passkey, checks it itself, counts the five minutes and
// ends it (rs/bins/novie-hand); the server in between only carries messages (rs/bins/noevia-server/src/novie_hand.rs). So nothing here is a safeguard: this file asks,
// sends what he touches and types while he has it, and says what it is told. What is typed is not kept.
import { fetchDiaryBridgeStatus } from './diary-bridge-api';

export const HAND_PATH = '/api/novie-screen/hand';

/** Why she has it (again), for the words on the page. `null`: he gave it back or changed his mind, so there is nothing to explain. */
export type HandEnd = 'idle' | 'longest' | 'elsewhere' | 'lost' | 'diary' | 'passkey' | 'unable' | null;
export type HandState = { at: 'hers'; why: HandEnd } | { at: 'asking' } | { at: 'mine'; backIn: number | null };

/** The last word of the server or of her computer (`Over::word` and novie_hand.rs), as one of ours. */
export function endOf(word: unknown): HandEnd {
  switch (word) {
    case 'gave-back': return null;
    case 'idle': case 'longest': case 'elsewhere': case 'diary': return word;
    case 'refused': case 'late': return 'passkey';
    case 'silent': case 'line-lost': case 'page-left': return 'lost';
    default: return 'unable';
  }
}

/** Longest text for one press of "Paste". */
export const PASTE_MAX = 4000;
const PIECE = 1000; // characters: four bytes each at most, so always below the 4096 bytes her computer takes at once
const STILL_HERE_MS = 5000;
const FIRST_WORD_MS = 12_000;

const message = (kind: number, body: ArrayLike<number> = []): Uint8Array<ArrayBuffer> => {
  const out = new Uint8Array(3 + body.length);
  out.set([kind, body.length >> 8, body.length & 255]);
  out.set(body, 3);
  return out;
};
const u32 = (n: number) => [n >>> 24, (n >> 16) & 255, (n >> 8) & 255, n & 255];
const utf8 = (s: string) => new TextEncoder().encode(s);

/** The messages, byte for byte as rs/crates/screen-hand/src/wire.rs reads them. */
export const wire = {
  answer: (json: string) => message(1, utf8(json)),
  key: (sym: number, down: boolean) => message(3, [...u32(sym), down ? 1 : 0]),
  text: (s: string) => message(4, utf8(s)),
  stillHere: () => message(5),
  giveBack: () => message(6),
  /** A key or pointer message of noVNC's as one of ours; `null` for anything else. */
  touch(m: Uint8Array): Uint8Array<ArrayBuffer> | null {
    if (m[0] === 4 && m.length === 8) return message(3, [...m.subarray(4, 8), m[1] ? 1 : 0]);
    if (m[0] === 5 && m.length === 6) return message(2, [...m.subarray(2, 6), m[1] & 127]);
    return null;
  },
};

export interface HandTools {
  open: () => WebSocket;
  /** Asks for the passkey and gives the browser's answer. */
  passkey: (options: unknown) => Promise<unknown>;
  diaryLocked: () => Promise<boolean>;
}
const TOOLS: HandTools = {
  open: () => new WebSocket(new URL(HAND_PATH, window.location.href.replace(/^http/, 'ws'))),
  passkey: async (options) => (await import('@simplewebauthn/browser')).startAuthentication({ optionsJSON: options as never }),
  diaryLocked: async () => (await fetchDiaryBridgeStatus())?.diaryTainted === true,
};

export interface Hand {
  /** What noVNC would have sent to a screen. */
  touch: (m: Uint8Array) => void;
  /** Presses and releases one key. */
  tap: (sym: number) => void;
  text: (s: string) => void;
  /** Whether he sees her screen as it is now. While he doesn't, nothing he does goes out, and nothing is kept for later. */
  sees: (live: boolean) => void;
  giveBack: () => void;
  /** Leaves without a word, from the page going away. Her computer notices the line is gone. */
  stop: () => void;
}

interface Offer { challenge: string; rpId: string; passkeys: string[] }
const isOffer = (o: unknown): o is Offer => {
  const v = o as Partial<Offer> | null;
  return !!v && typeof v.challenge === 'string' && typeof v.rpId === 'string' && Array.isArray(v.passkeys) && v.passkeys.every((p) => typeof p === 'string');
};

/** Asks to take over. `tell` hears every change, last of all that she has it again. */
export function takeOver(tell: (state: HandState) => void, tools: HandTools = TOOLS): Hand {
  let state: HandState = { at: 'asking' };
  let over = false;
  let spoken = false;
  let seeing = true;
  const down = new Map<number, Uint8Array<ArrayBuffer>>(); // the keys held at the moment, each with the message that lets go of it
  let pressed: Uint8Array<ArrayBuffer> | null = null; // where the pointer is held
  let beat: number | undefined;
  let count: number | undefined;
  const say = (next: HandState) => { state = next; tell(next); };
  const line = tools.open();

  const clear = () => { window.clearTimeout(patience); window.clearInterval(beat); window.clearInterval(count); };
  const end = (why: HandEnd) => {
    if (over) return;
    over = true;
    clear();
    line.close();
    say({ at: 'hers', why });
  };
  const patience = window.setTimeout(() => end('unable'), FIRST_WORD_MS);
  const send = (m: Uint8Array<ArrayBuffer>) => { if (!over && line.readyState === 1) line.send(m); };
  const kept = () => { if (state.at === 'mine' && state.backIn !== null) { window.clearInterval(count); say({ at: 'mine', backIn: null }); } };
  const act = (m: Uint8Array<ArrayBuffer>) => { if (state.at !== 'mine' || !seeing) return; send(m); kept(); };

  const ask = async (offer: Offer) => {
    let answer: unknown;
    try {
      answer = await tools.passkey({
        challenge: offer.challenge, rpId: offer.rpId, userVerification: 'required', timeout: 110_000,
        allowCredentials: offer.passkeys.map((id) => ({ id, type: 'public-key' })),
      });
    } catch (e) {
      const name = e instanceof Error ? e.name : '';
      end(name === 'NotAllowedError' || name === 'AbortError' ? null : 'passkey');
      return;
    }
    send(wire.answer(JSON.stringify(answer)));
  };
  const hear = (said: Record<string, unknown>) => {
    if (isOffer(said.offer) && !spoken) {
      spoken = true;
      window.clearTimeout(patience);
      void ask(said.offer);
    } else if (typeof said.yours === 'number' && state.at === 'asking') {
      beat = window.setInterval(() => send(wire.stillHere()), STILL_HERE_MS);
      say({ at: 'mine', backIn: null });
    } else if (typeof said.soon === 'number' && state.at === 'mine') {
      let left = said.soon;
      window.clearInterval(count);
      say({ at: 'mine', backIn: left });
      count = window.setInterval(() => { left = Math.max(0, left - 1); say({ at: 'mine', backIn: left }); }, 1000);
    } else if ('over' in said) end(endOf(said.over));
  };
  line.addEventListener('message', (e: MessageEvent) => {
    if (over || typeof e.data !== 'string') return;
    let said: unknown;
    try { said = JSON.parse(e.data); } catch { return; }
    if (said && typeof said === 'object') hear(said as Record<string, unknown>);
  });
  line.addEventListener('close', () => {
    if (over) return;
    if (spoken) { end('lost'); return; }
    // Turned away before a word: with the Diary lock on, the address itself is closed.
    void tools.diaryLocked().catch(() => false).then((locked) => end(locked ? 'diary' : 'unable'));
  });

  tell(state);
  return {
    touch: (m) => {
      const ours = wire.touch(m);
      if (!ours || !seeing) return;
      if (ours[0] === 3) { const sym = new DataView(ours.buffer).getUint32(3); if (ours[7]) down.set(sym, wire.key(sym, false)); else down.delete(sym); }
      if (ours[0] === 2) { pressed = ours[7] ? ours.slice() : null; if (pressed) pressed[7] = 0; }
      act(ours);
    },
    sees: (live) => {
      if (live === seeing) return;
      // What he still held would stay held on her computer: the viewer that would let go of it is gone.
      if (!live && state.at === 'mine') { for (const up of down.values()) send(up); if (pressed) send(pressed); }
      down.clear();
      pressed = null;
      seeing = live;
    },
    tap: (sym) => { act(wire.key(sym, true)); act(wire.key(sym, false)); },
    text: (s) => { const all = [...s]; for (let i = 0; i < all.length; i += PIECE) act(wire.text(all.slice(i, i + PIECE).join(''))); },
    giveBack: () => {
      if (state.at !== 'mine') { end(null); return; }
      send(wire.giveBack());
      // Her computer answers when it has let go. If the line is dead, closing it does the same.
      window.setTimeout(() => end(null), 1500);
    },
    stop: () => { if (over) return; over = true; clear(); line.close(); },
  };
}

/** What a phone's keyboard did to a text field, as keys: how many times back, and the new text. Works for corrections, dictation and swiping, too. */
export function typedInto(before: string, after: string): { back: number; text: string } {
  const [a, b] = [[...before], [...after]];
  let same = 0;
  while (same < a.length && same < b.length && a[same] === b[same]) same += 1;
  return { back: a.length - same, text: b.slice(same).join('') };
}

/** Keys a text field gives no text for, as X11 calls them. */
export const KEYS: Partial<Record<string, number>> = {
  Backspace: 0xff08, Tab: 0xff09, Enter: 0xff0d, Escape: 0xff1b, Home: 0xff50, ArrowLeft: 0xff51, ArrowUp: 0xff52, ArrowRight: 0xff53, ArrowDown: 0xff54, End: 0xff57, Delete: 0xffff,
};
