import { useEffect, useId, useLayoutEffect, useRef, useState, type CSSProperties, type ReactNode } from 'react';
import { ChevronDown } from 'lucide-react';
import { cn } from '../lib/utils';
import { prefersReducedMotion } from '../lib/motion';
import { readPref, writePref } from '../lib/persist';
import { diarySum, isDiaryAnswer, lineStep, stepsSeconds, type DiaryWord, type LiveStep } from '../lib/live-steps';
import type { ToolCallView } from '../../shared/types';
import '../i18n/chat';
import { useT, type Translate } from '../i18n';

// The live line at a running answer (A53): what happens now, in one line, and the list of steps behind it. It takes the place of the thinking
// panel and the tool rows. One list, two heights: folded, its window is one row high and stands at the current step; opened, it is as high as
// the list. What a step may say is decided in lib/live-steps.ts; this only draws it.

const OPEN_PREF = 'steps.open';
/** Steps faster than this don't run through the line: it shows the newest, the list has them all. */
const STEP_MS = 700;
/** The thinking moves on at most this often, so that it can be read. */
const DETAIL_MS = 2000;
/** A screen reader hears of a new kind at most this often. */
const SAID_MS = 5000;
/** More than this many: the older ones become one row, and this many less one stay. */
const ROWS_MAX = 7;
const EASE = 'cubic-bezier(0.22, 1, 0.36, 1)';

const DIARY_WORD = {
  reading: 'chat.steps.kind.diary', writing: 'chat.steps.diary.writing', using: 'chat.steps.diary.using', asking: 'chat.steps.kind.asking',
  read: 'chat.steps.diaryRead', wrote: 'chat.steps.diary.wrote', used: 'chat.steps.diary.used', declined: 'chat.steps.diary.declined', unfinished: 'chat.steps.diary.unfinished',
} as const satisfies Record<DiaryWord, string>;

export const stepWord = (t: Translate, s: LiveStep): string => (s.kind === 'other' ? s.title ?? t('chat.steps.kind.tool')
  : s.kind === 'diary' ? t(DIARY_WORD[s.diary ?? 'used']) : t(`chat.steps.kind.${s.kind}`));

/** How it ended, when it did not do what its name says. A Diary step has that in its own words. */
const stepEnd = (t: Translate, s: LiveStep, parts: CallParts): string => (!s.ended || s.kind === 'diary' ? ''
  : s.ended === 'failed' ? t('chat.steps.failed') : s.call && s.call.status !== 'running' && s.call.status !== 'pending' ? parts.status(s.call) : t(s.ended === 'declined' ? 'chat.tool.denied' : 'chat.steps.unfinished'));

const duration = (t: Translate, seconds: number): string => (seconds < 60 ? t('chat.steps.seconds', { s: seconds })
  : t('chat.steps.minutes', { m: Math.floor(seconds / 60), s: seconds % 60 }));

/** `value`, changing at most every `ms`. An empty value and a new `of` count at once: words that must go never wait. */
function useHeld(value: string | null, of: string, ms: number): string | null {
  const [held, setHeld] = useState(() => ({ value, of, at: Date.now() }));
  const now = !value || held.of !== of || !held.value;
  useEffect(() => {
    if (held.of === of && held.value === value) return undefined;
    const set = () => setHeld({ value, of, at: Date.now() });
    if (now) { set(); return undefined; }
    const timer = setTimeout(set, Math.max(0, held.at + ms - Date.now()));
    return () => clearTimeout(timer);
  }, [value, of, ms, now, held]);
  return now ? value : held.value;
}

/** A tool call's state and its content: the same words and the same content as the chat's tool rows. */
export interface CallParts { status: (c: ToolCallView) => string; body: (c: ToolCallView) => ReactNode }

function Words({ word, detail, strong }: { word: string; detail: string | null; strong: boolean }) {
  return (
    <span className="min-w-0 flex-1 truncate text-sm">
      <span className={cn('font-medium', strong ? 'text-fg' : 'text-fg-muted')}>{word}{detail && ':'}</span>
      {detail && <span dir="auto" className={strong ? 'text-fg-muted' : 'text-fg-subtle'}> {detail}</span>}
    </span>
  );
}

function StepRow({ step, detail, now, parts, thought, startOpen }: { step: LiveStep; detail: string | null; now: boolean; parts: CallParts; thought: (text: string) => ReactNode; startOpen: boolean }) {
  const t = useT();
  const id = useId();
  const [open, setOpen] = useState(startOpen);
  const { call } = step;
  const inside = call ? () => parts.body(call) : step.thought ? () => thought(step.thought!) : null;
  const seconds = step.state === 'open' ? null : stepsSeconds([step]);
  const end = stepEnd(t, step, parts) || (seconds === null ? '' : duration(t, seconds));
  const row = <>
    <Words word={stepWord(t, step)} detail={detail} strong={now} />
    {end && <span className="shrink-0 pr-8 text-xs text-fg-subtle tabular-nums">{end}</span>}
  </>;
  return (
    <li data-step={step.kind} data-step-call={call?.name} data-step-state={step.state}>
      {inside
        ? <button type="button" data-tap="own" aria-expanded={open} aria-controls={`${id}-in`} onClick={() => setOpen(!open)} className="nv-step-row min-w-0 rounded-sm hover:bg-hover">{row}</button>
        : <div className="nv-step-row min-w-0">{row}</div>}
      {inside && open && <div id={`${id}-in`} data-step-inside="" className="mb-2 min-w-0 border-l border-border py-1 pl-3">{inside()}</div>}
    </li>
  );
}

/**
 * `running`: the answer has not begun to speak, so the line says what happens now. After that it is the number of steps and their time.
 * `last`: only the newest reply follows the choice made on this device; an older one starts folded.
 * `alone`: thoughts are all this reply has, so they are open.
 */
export function LiveSteps({ steps, live, running, last, alone, parts, thought, note }: {
  steps: LiveStep[]; live: boolean; running: boolean; last: boolean; alone: boolean; parts: CallParts; thought: (text: string) => ReactNode; note?: string | null;
}) {
  const t = useT();
  const id = useId();
  const box = useRef<HTMLDivElement>(null);
  const list = useRef<HTMLOListElement>(null);
  const [open, setOpen] = useState(() => alone || (last && readPref<boolean>(OPEN_PREF, false) === true));
  const [all, setAll] = useState(false);
  const touched = useRef(false);
  useEffect(() => { if (alone && !touched.current) setOpen(true); }, [alone]);

  const newest = running ? lineStep(steps) : null;
  const shownId = useHeld(newest?.id ?? null, '', STEP_MS);
  // Looked up again each time, so that what the step may say is never older than the list.
  const now = running ? steps.find((s) => s.id === shownId) ?? newest : null;
  const detail = useHeld(now?.detail ?? null, now?.id ?? '', DETAIL_MS);
  const word = now ? stepWord(t, now) : '';
  const end = now ? stepEnd(t, now, parts) : '';
  const said = useHeld(live && now ? [word, end].filter(Boolean).join(', ') : null, '', SAID_MS);

  const folded = all || steps.length <= ROWS_MAX ? 0 : steps.length - ROWS_MAX + 1;
  const rows = steps.slice(folded);
  const head = now ? 0 : 1;
  // Folded away, the line's own step can only be an older one that is still running; the window then stands at the row of the earlier ones.
  const at = now ? Math.max(0, rows.indexOf(now)) + (folded ? 1 : 0) : 0;

  // The next step comes from below, the last one leaves at the top.
  const line = useRef<string | null>(null);
  useLayoutEffect(() => {
    const before = line.current;
    line.current = now?.id ?? null;
    if (!before || !now || before === now.id || open || !list.current?.animate || prefersReducedMotion()) return;
    const y = (n: number) => `0 calc(${-n} * var(--step-row))`;
    list.current.animate([{ translate: y(at - 1) }, { translate: y(at) }], { duration: 280, easing: EASE });
  }, [now?.id, open, at, now]);

  if (!steps.length) return null;
  const toggle = () => {
    touched.current = true;
    const next = !open;
    const from = box.current?.getBoundingClientRect().height ?? 0;
    setOpen(next);
    if (last) writePref(OPEN_PREF, next);
    if (!box.current?.animate || prefersReducedMotion()) return;
    // The height is known once the list is drawn at its new one.
    requestAnimationFrame(() => {
      const el = box.current;
      if (!el || !list.current) return;
      const timing = { duration: next ? 420 : 380, easing: EASE };
      // Opening starts where the current step stands in the opened list, which can have higher rows.
      const row = list.current.children[at];
      const shift = next && row instanceof HTMLElement ? `0 ${-row.offsetTop}px` : `0 calc(${-at} * var(--step-row))`;
      el.animate([{ height: `${from}px` }, { height: `${el.getBoundingClientRect().height}px` }], timing);
      if (at) list.current.animate(next ? [{ translate: shift }, { translate: '0 0' }] : [{ translate: '0 0' }, { translate: shift }], timing);
    });
  };

  const seconds = stepsSeconds(steps);
  const count = t.plural('chat.steps.count', steps.length);
  const sum = `${isDiaryAnswer(steps) ? t(DIARY_WORD[diarySum(steps)]) : seconds === null ? count : t('chat.steps.withTime', { steps: count, time: duration(t, seconds) })}${note ? ` · ${note}` : ''}`;
  return (
    <div data-live-steps={now ? 'running' : 'over'} data-open={open} className="nv-steps min-w-0" style={{ '--at': at } as CSSProperties}>
      <div ref={box} className="nv-steps-window">
        <ol ref={list} id={`${id}-list`} aria-label={t('chat.steps.list')} data-steps-list="" inert={!open} className="flex min-w-0 flex-col">
          {head > 0 && <li data-steps-sum="" className="nv-step-row min-w-0 pr-8 text-sm text-fg-subtle"><span className="min-w-0 truncate">{sum}</span></li>}
          {folded > 0 && (
            <li>
              <button type="button" data-steps-earlier="" data-tap="own" onClick={() => setAll(true)} className="nv-step-row min-w-0 pr-8 text-sm text-fg-subtle hover:text-fg-muted">{t.plural('chat.steps.earlier', folded)}</button>
            </li>
          )}
          {rows.map((s) => (
            <StepRow key={s.id} step={s} detail={s === now ? detail : s.detail} now={s === now} parts={parts} thought={thought} startOpen={alone && s.kind === 'thinking'} />
          ))}
        </ol>
      </div>
      {/* The whole folded row is one button; opened beside running steps, only its arrow is, so that the first step can be opened too. */}
      <button type="button" data-steps-toggle="" data-tap="own" aria-expanded={open} aria-controls={`${id}-list`} aria-label={now ? `${word}${detail ? `: ${detail}` : ''}${end ? `, ${end}` : ''}` : sum} onClick={toggle}
        className={cn('absolute right-0 flex h-11 items-center justify-end rounded-sm text-fg-subtle hover:text-fg focus-visible:ring-2 focus-visible:ring-brand', open ? '-top-4 pt-4' : '-top-2', open && now ? 'w-11' : 'left-0')}>
        <ChevronDown aria-hidden className={cn('size-4 shrink-0 transition-transform duration-md ease-standard motion-reduce:transition-none', open && 'rotate-180')} strokeWidth={1.75} />
      </button>
      {live && <p role="status" aria-live="polite" data-steps-said="" className="sr-only">{said}</p>}
    </div>
  );
}
