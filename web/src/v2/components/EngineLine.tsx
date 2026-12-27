import { useEffect, useId, useState } from 'react';
import { ChevronDown } from 'lucide-react';
import { cn } from '../lib/utils';
import { usePref } from '../lib/persist';
import { engineNumbers, type EngineNumber, type EngineSaid, type EngineView, type Said } from '../lib/engine-line';
import '../i18n/chat';
import { useT, type Translate } from '../i18n';
import { formatCount, formatPct } from '../i18n/format';
import { Button } from './ui/button';

// The engine's part of the live line (A53): waiting, waking up, reading, thinking, shortening, and how it ended. It stands where the steps
// stand, never beside them. Which words are true is decided in lib/engine-line.ts.

/** Most answers begin sooner than this: until then nothing is said at all. */
const QUIET_MS = 2000;

const sentence = (t: Translate, s: Said): string => {
  const n = s.n && typeof s.n.pct === 'number' ? { ...s.n, pct: formatPct(s.n.pct) } : s.n;
  return t(`chat.engine.${s.text}`, n);
};
const spoken = (t: Translate, s: EngineSaid): string => [s.first, ...s.rest].map((x) => sentence(t, x)).join(' ');

function numberText(t: Translate, v: EngineNumber['value']): string {
  switch (v.kind) {
    case 'nothing': return t('chat.engine.nothing');
    case 'why': return t(`chat.engine.why.${v.why}`);
    case 'tokens': return t('chat.engine.tokens', { n: formatCount(v.n) });
    case 'perSecond': return t('chat.engine.perSecond', { n: formatCount(Math.round(v.n)) });
    case 'percent': return formatPct(v.n);
    case 'seconds': return v.n < 60 ? t('chat.steps.seconds', { s: v.n }) : t('chat.steps.minutes', { m: Math.floor(v.n / 60), s: v.n % 60 });
    default: return formatCount(v.n);
  }
}

/** Nothing before the answer is `QUIET_MS` old. */
function useQuiet(since: number | undefined): boolean {
  const left = () => (since === undefined ? 0 : since + QUIET_MS - Date.now());
  const [quiet, setQuiet] = useState(() => left() > 0);
  useEffect(() => {
    const ms = since === undefined ? 0 : since + QUIET_MS - Date.now();
    if (ms <= 0) { setQuiet(false); return undefined; }
    setQuiet(true);
    const timer = setTimeout(() => setQuiet(false), ms);
    return () => clearTimeout(timer);
  }, [since]);
  return quiet;
}

export function EngineLine({ view, said, since }: { view: EngineView; said: EngineSaid; since?: number }) {
  const t = useT();
  const id = useId();
  const [open, setOpen] = usePref('engine.open', false);
  const quiet = useQuiet(since);
  // A screen reader hears a new state, and once more at half; never each number.
  const half = view.pct !== null && view.pct >= 50 && view.pct < 100;
  const moment = `${said.code}${half ? '-half' : ''}`;
  const [heard, setHeard] = useState({ moment: '', words: '' });
  useEffect(() => { if (!quiet && heard.moment !== moment) setHeard({ moment, words: spoken(t, said) }); }, [quiet, moment, heard, said, t]);
  if (quiet) return null;
  const numbers = engineNumbers(view);
  const words = (
    <span className="min-w-0 flex-1 text-sm">
      <span className="text-fg">{sentence(t, said.first)}</span>
      {said.rest.length > 0 && <span className="block text-fg-subtle">{said.rest.map((x) => sentence(t, x)).join(' ')}</span>}
    </span>
  );
  return (
    <div data-engine-line={said.code} className="nv-tab-in flex min-w-0 flex-col gap-2">
      {numbers.length > 0
        ? (
          <button type="button" aria-expanded={open} aria-controls={`${id}-n`} onClick={() => setOpen(!open)} className="flex min-w-0 items-start gap-3 rounded-sm text-left phone:min-h-touch">
            {words}<ChevronDown aria-hidden strokeWidth={1.75} className={cn('mt-0.5 size-4 shrink-0 text-fg-subtle transition-transform duration-md ease-standard motion-reduce:transition-none', open && 'rotate-180')} />
          </button>
        ) : <div className="flex min-w-0">{words}</div>}
      {open && numbers.length > 0 && (
        <dl id={`${id}-n`} data-engine-numbers="" className="nv-engine-numbers text-xs">
          {numbers.map((r) => <div key={r.row} data-row={r.row} className="contents"><dt className="text-fg-subtle">{t(`chat.engine.row.${r.row}`)}</dt><dd className="text-fg-muted tabular-nums">{numberText(t, r.value)}</dd></div>)}
        </dl>
      )}
      <p role="status" aria-live="polite" data-engine-said="" className="sr-only">{heard.words}</p>
    </div>
  );
}

/** How the engine ended it: what happened, then one button. Calm, and never a joke. */
export function EngineEnd({ said, busy = false, onAction }: { said: EngineSaid; busy?: boolean; onAction?: () => void }) {
  const t = useT();
  return (
    <div role={said.code === 'length' ? 'note' : 'alert'} data-engine-end={said.code} className="flex flex-col items-start gap-3 text-sm">
      <p><span className="text-fg">{sentence(t, said.first)}</span>{said.rest.length > 0 && <span className="block text-fg-muted">{said.rest.map((x) => sentence(t, x)).join(' ')}</span>}</p>
      {said.action && onAction && <Button size="sm" variant="secondary" disabled={busy} onClick={onAction}>{busy ? t('chat.engine.shorteningNow') : t(`chat.engine.do.${said.action}`)}</Button>}
    </div>
  );
}
