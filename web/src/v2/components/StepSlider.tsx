import { useEffect, useRef, useState, type CSSProperties, type KeyboardEvent, type PointerEvent, type ReactNode } from 'react';
import './step-slider.css';

// How much a model thinks, as one slider: a dot for each level there really is (owner, Dec 24, 2026: "it only replaces the thinking slider, not the whole
// interface"). It stands where the thinking setting stands in the model menu. The words come from the caller, so this file knows no language and no surface.

export interface Step { id: string; name: string }

/** The knob with its room, and how far the track begins to the right when the first step stands apart. The same numbers as in step-slider.css. */
const KNOB = 48, APART = 54;

/** One wide pill with a dot for each step. The knob follows the finger and rests on a step; nothing is chosen before it is let go. */
export function StepSlider({ title, steps, now, apart: sign, closed = [], busy: held = false, disabled = false, describedBy, onStep, onOver }: {
  title: string; steps: readonly Step[]; now: string;
  /** The first step is no amount ("Auto": the model does what it does by itself). It gets a round place of its own with this sign in it, and the track begins after it. */
  apart?: ReactNode;
  /** Steps that may not be chosen. They stay in sight, and the knob doesn't go there. */
  closed?: readonly string[];
  busy?: boolean; disabled?: boolean; describedBy?: string;
  /** A promise: what was chosen stays under the knob until it is settled. Then `now` counts, also when it is the old step. */
  onStep: (id: string) => unknown;
  /** The step under the finger. */
  onOver?: (id: string | null) => void;
}) {
  const last = steps.length - 1, apart = !!sign;
  const open = steps.flatMap((s, i) => (closed.includes(s.id) ? [] : [i]));
  const least = open[0] ?? 0, most = open.at(-1) ?? 0;
  const at = Math.max(0, steps.findIndex((s) => s.id === now));
  const track = useRef<HTMLDivElement>(null);
  /** While it slides: how far the knob is from the left, and the step it would rest on. */
  const [drag, setDrag] = useState<{ x: number; to: number } | null>(null);
  const [want, setWant] = useState<number | null>(null);
  const later = useRef<number | undefined>(undefined);
  const [sent, setSent] = useState(false);
  const busy = held || disabled || sent;
  /** Chosen with the keyboard and not told yet: told when the menu closes before the short wait is over. */
  const owed = useRef<(() => void) | null>(null);
  /** The same choice, at once: he goes on to something else in the menu, and what he does there comes after it. */
  const settle = useRef<(() => void) | null>(null);
  useEffect(() => () => { window.clearTimeout(later.current); owed.current?.(); owed.current = null; }, []);
  // The list can get shorter while a choice is on its way.
  const stands = Math.min(last, want ?? at);
  const shown = drag?.to ?? stands;
  const first = apart ? 1 : 0, base = apart ? APART : 0;
  /** Where a step is: 0 to 1 on the track. */
  const part = (i: number) => Math.max(0, i - first) / Math.max(1, last - first);
  const alone = (i: number) => apart && i === 0;
  const choose = (i: number) => {
    if (i === at) { setWant(null); onOver?.(null); return; }
    setWant(i); setSent(true);
    void Promise.resolve(onStep(steps[i]!.id)).catch(() => undefined).then(() => { setSent(false); setWant(null); onOver?.(null); });
  };
  const where = (e: PointerEvent) => {
    const r = track.current!.getBoundingClientRect(), room = Math.max(1, r.width - KNOB);
    const left = (i: number) => (alone(i) ? 0 : base + part(i) * Math.max(0, room - base));
    const x = getComputedStyle(track.current!).direction === 'rtl' ? r.right - e.clientX : e.clientX - r.left;
    const knob = Math.min(left(most), Math.max(left(least), x - KNOB / 2));
    return { x: knob, to: open.reduce((best, i) => (Math.abs(left(i) - knob) < Math.abs(left(best) - knob) ? i : best), least) };
  };
  const key = (e: KeyboardEvent) => {
    const by = { ArrowRight: 1, ArrowUp: 1, ArrowLeft: -1, ArrowDown: -1 }[e.key];
    const to = e.key === 'Home' ? least : e.key === 'End' ? most : by === undefined ? undefined : open.filter((i) => (i - stands) * by > 0).at(by > 0 ? 0 : -1) ?? stands;
    if (to === undefined || busy) return;
    e.preventDefault(); e.stopPropagation();
    setWant(to);
    onOver?.(steps[to]!.id);
    // Several presses are one choice.
    window.clearTimeout(later.current);
    owed.current = to === at ? null : () => { void onStep(steps[to]!.id); };
    settle.current = () => { window.clearTimeout(later.current); owed.current = null; settle.current = null; choose(to); };
    later.current = window.setTimeout(() => settle.current?.(), 450);
  };
  const style = { '--base': `${base}px`, '--from': drag ? `${drag.x}px` : alone(stands) ? '0px' : 'var(--base)', '--p': drag || alone(stands) ? 0 : part(stands), '--much': alone(shown) ? 0 : part(shown) } as CSSProperties;
  return (
    <div
      ref={track} role="slider" tabIndex={0} data-own-swipe="" data-vaul-no-drag="" data-step-slider="" data-dragging={drag ? '' : undefined} className="step-slider" style={style}
      aria-label={title} aria-valuemin={least} aria-valuemax={most} aria-valuenow={shown} aria-valuetext={steps[shown]!.name} aria-disabled={busy || undefined} aria-describedby={describedBy} data-off={disabled ? '' : undefined}
      onKeyDown={key} onBlur={() => settle.current?.()}
      onPointerDown={(e) => { if (busy || e.button !== 0) return; window.clearTimeout(later.current); owed.current = null; settle.current = null; e.currentTarget.setPointerCapture?.(e.pointerId); const to = where(e); setDrag(to); onOver?.(steps[to.to]!.id); }}
      onPointerMove={(e) => { if (!drag) return; const to = where(e); setDrag(to); onOver?.(steps[to.to]!.id); }}
      onPointerUp={(e) => { if (!drag) return; const { to } = where(e); setDrag(null); choose(to); }}
      onPointerCancel={() => { setDrag(null); setWant(null); onOver?.(null); }}
    >
      {apart && <span aria-hidden data-on={shown === 0 ? '' : undefined} className="step-apart" />}
      <span aria-hidden className="step-track"><span className="step-fill" /></span>
      {steps.map((s, i) => alone(i) ? null : <span key={s.id} aria-hidden data-step={s.id} data-barred={open.includes(i) ? undefined : ''} data-under={!alone(shown) && i <= shown ? '' : undefined} className="step-dot" style={{ '--at': part(i) } as CSSProperties} />)}
      <span aria-hidden className="step-knob" />
      {apart && <span aria-hidden data-step={steps[0]!.id} data-barred={open.includes(0) ? undefined : ''} data-on={shown === 0 ? '' : undefined} className="step-sign">{sign}</span>}
    </div>
  );
}
