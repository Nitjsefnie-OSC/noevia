// The part of noVNC 1.7.0 that is used (it ships no types). It turns touches and keys into messages for a screen; novie-screen.ts takes those off the line. No clipboard.
declare module '@novnc/novnc' {
  export default class RFB extends EventTarget {
    constructor(target: HTMLElement, channel: WebSocket, options?: { shared?: boolean });
    viewOnly: boolean;
    scaleViewport: boolean;
    clipViewport: boolean;
    dragViewport: boolean;
    focusOnClick: boolean;
    background: string;
    focus(): void;
    disconnect(): void;
  }
}
