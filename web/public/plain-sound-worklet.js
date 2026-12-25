// Runs in the browser's audio thread and hands the microphone's raw samples to the page (src/v2/lib/plain-sound.ts), one channel, in pieces of a tenth of a second
// or so. A file of its own because the page's rules allow scripts from its own address only. Nothing is encoded, so nobody ever has to decode anything.
const PIECE = 4096;

class PlainSound extends AudioWorkletProcessor {
  constructor() {
    super();
    this.piece = new Float32Array(PIECE);
    this.filled = 0;
    this.over = false;
    this.port.onmessage = () => { this.over = true; this.give(); this.port.postMessage(null); };
  }

  give() {
    if (this.filled) this.port.postMessage(this.piece.slice(0, this.filled));
    this.filled = 0;
  }

  process(inputs) {
    if (this.over) return false;
    const channels = inputs[0] || [];
    const length = channels.length ? channels[0].length : 0;
    for (let i = 0; i < length; i += 1) {
      let sum = 0;
      for (const channel of channels) sum += channel[i];
      this.piece[this.filled] = sum / channels.length;
      this.filled += 1;
      if (this.filled === PIECE) this.give();
    }
    return true;
  }
}

registerProcessor('plain-sound', PlainSound);
