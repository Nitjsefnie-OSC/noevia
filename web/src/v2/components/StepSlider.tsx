import { useEffect, useRef, useState, type CSSProperties, type KeyboardEvent, type PointerEvent } from 'react';
import './step-slider.css';

// How much a model thinks, as one slider: a dot for each level there really is (owner, Dec 24, 2026: "it only replaces the thinking slider, not the whole
// interface"). It stands where the thinking setting stands in the model menu. The words come from the caller, so this file knows no language and no surface.

export interface Step { id: string; name: string }

/** One wide pill with a dot for each step. The knob follows the finger and rests on a step; nothing is chosen before it is let go. */
export function StepSlider({ title, steps, now, most, busy: held = false, disabled = false, describedBy, onStep, onOver }: {
  title: string; steps: readonly Step[]; now: string;
  /** The highest step that may be chosen, by its place in `steps`. The dots after it stay in sight, and the knob stops here. */
  most?: number;
  busy?: boolean; disabled?: boolean; describedBy?: string;
  /** A promise: what was chosen stays under the knob until it is settled. Then `now` counts, also when it is the old step. */
  onStep: (id: string) => unknown;
  /** The step under the finger. */
  onOver?: (id: string | null) => void;
}) {
  const last = steps.length - 1;
  const end = Math.max(0, Math.min(last, most ?? last));
  const at = Math.max(0, steps.findIndex((s) => s.id === now));
  const track = useRef<HTMLDivElement>(null);
  const [drag, setDrag] = useState<number | null>(null);
  const [want, setWant] = useState<number | null>(null);
  const later = useRef<number | undefined>(undefined);
  const [sent, setSent] = useState(false);
  const busy = held || disabled || sent;
  /** Chosen with the keyboard and not told yet: told when the menu closes before the short wait is over. */
  const owed = useRef<(() => void) | null>(null);
  useEffect(() => () => { window.clearTimeout(later.current); owed.current?.(); owed.current = null; }, []);
  // The list can get shorter while a choice is on its way.
  const stands = Math.min(last, want ?? at);
  const p = drag ?? stands / Math.max(1, last);
  const nearest = (v: number) => Math.min(end, Math.round(v * last));
  const choose = (i: number) => {
    if (i === at) { setWant(null); onOver?.(null); return; }
    setWant(i); setSent(true);
    void Promise.resolve(onStep(steps[i]!.id)).catch(() => undefined).then(() => { setSent(false); setWant(null); onOver?.(null); });
  };
  const where = (e: PointerEvent) => {
    const r = track.current!.getBoundingClientRect(), knob = 24;
    const v = Math.min(1, Math.max(0, (e.clientX - r.left - knob) / Math.max(1, r.width - 2 * knob)));
    return Math.min(end / last, getComputedStyle(track.current!).direction === 'rtl' ? 1 - v : v);
  };
  const key = (e: KeyboardEvent) => {
    const to = { ArrowRight: stands + 1, ArrowUp: stands + 1, ArrowLeft: stands - 1, ArrowDown: stands - 1, Home: 0, End: end }[e.key];
    if (to === undefined || busy) return;
    e.preventDefault(); e.stopPropagation();
    const i = Math.min(end, Math.max(0, to));
    setWant(i);
    onOver?.(steps[i]!.id);
    // Several presses are one choice.
    window.clearTimeout(later.current);
    owed.current = i === at ? null : () => { void onStep(steps[i]!.id); };
    later.current = window.setTimeout(() => { owed.current = null; choose(i); }, 450);
  };
  const shown = drag === null ? stands : nearest(drag);
  return (
    <div
      ref={track} role="slider" tabIndex={0} data-own-swipe="" data-vaul-no-drag="" data-step-slider="" data-dragging={drag === null ? undefined : ''} className="step-slider" style={{ '--p': p } as CSSProperties}
      aria-label={title} aria-valuemin={0} aria-valuemax={end} aria-valuenow={shown} aria-valuetext={steps[shown]!.name} aria-disabled={busy || undefined} aria-describedby={describedBy} data-off={disabled ? '' : undefined}
      onKeyDown={key}
      onPointerDown={(e) => { if (busy || e.button !== 0) return; e.currentTarget.setPointerCapture?.(e.pointerId); const v = where(e); setDrag(v); onOver?.(steps[nearest(v)]!.id); }}
      onPointerMove={(e) => { if (drag === null) return; const v = where(e); setDrag(v); onOver?.(steps[nearest(v)]!.id); }}
      onPointerUp={(e) => { if (drag === null) return; const i = nearest(where(e)); setDrag(null); choose(i); }}
      onPointerCancel={() => { setDrag(null); onOver?.(null); }}
    >
      <span aria-hidden className="step-fill" />
      {steps.map((s, i) => <span key={s.id} aria-hidden data-step={s.id} data-barred={i > end ? '' : undefined} data-under={i / last <= p + 0.001 ? '' : undefined} className="step-dot" style={{ '--at': i / last } as CSSProperties} />)}
      <span aria-hidden className="step-knob" />
    </div>
  );
}
