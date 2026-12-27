import { useState } from 'react';
import { Minimize2 } from 'lucide-react';
import { cn } from '../lib/utils';
import { useKeyboardOpen } from '../lib/use-keyboard-open';
import { Button } from './ui/button';
import { Popover, PopoverContent, PopoverTrigger } from './ui/popover';
import {
  AlertDialog, AlertDialogAction, AlertDialogCancel, AlertDialogContent, AlertDialogDescription, AlertDialogFooter, AlertDialogHeader, AlertDialogTitle,
} from './ui/alert-dialog';
import { formatShort, formatPct } from '../i18n/format';
import '../i18n/common';
import '../i18n/chat';
import { useT } from '../i18n';
import type { ContextState } from '../data/context-meter';
import { COMPACT_CONFIRM, meterSentence, partWord } from '../lib/context-model';

const fmt = (n: number) => formatShort(n);

/** C15: a thin gauge of how full the chat's memory is, the warning when it nears full, and Compact (asks first). */
export function ContextMeter({ state, disabled }: { state: ContextState; disabled?: boolean }) {
  const t = useT();
  const [asking, setAsking] = useState(false);
  const { view, show, compactable, busy, status, failed } = state;
  // A phone with its keyboard open has room for the talk or for this, not for both: tokens.css keeps one line of it, and only when the chat is full.
  const keyboardOpen = useKeyboardOpen();
  if (!show) return null;
  const warn = view ? meterSentence(view.level, compactable) : '';
  const tone = view?.level === 'full' ? 'bg-danger' : view?.level === 'warn' ? 'bg-warning' : 'bg-brand';
  const canCompact = compactable && !busy && !disabled;
  return (
    <section aria-label={t('chat.memory.title')} data-context-meter={view?.level ?? 'ok'} data-under-keyboard={keyboardOpen ? (compactable ? 'compact' : 'say') : undefined} className="mb-2 flex flex-col gap-1.5 px-1 text-xs text-fg-muted max-md:mb-1 max-md:px-0">
      <div className="flex flex-wrap items-center gap-x-3 gap-y-1">
        <Popover>
          <PopoverTrigger asChild>
            <button type="button" className="inline-flex min-h-8 phone:min-h-touch min-w-0 items-center gap-2 rounded-md px-1.5 text-left hover:bg-hover hover:text-fg max-md:px-2" aria-label={view ? t('chat.memory.ariaPercent', { percent: formatPct(view.percent) }) : t('chat.memory.ariaNone')}>
              <span>{t('chat.memory.title')}</span>
              {view && (
                <>
                  <span role="meter" aria-label={t('chat.memory.used')} aria-valuemin={0} aria-valuemax={100} aria-valuenow={view.percent} className="relative h-1.5 w-24 shrink-0 overflow-hidden rounded-full bg-selected">
                    <span className={cn('absolute inset-0 origin-left rtl:origin-right rounded-full transition-transform duration-sm ease-standard motion-reduce:transition-none', tone)} style={{ transform: `scaleX(${Number.isFinite(view.percent) ? Math.max(0, Math.min(100, view.percent)) / 100 : 0})` }} />
                  </span>
                  <span className="tabular-nums">{t('chat.memory.full', { percent: formatPct(view.percent) })}</span>
                </>
              )}
              {!view && <span>{t('chat.memory.notMeasured')}</span>}
            </button>
          </PopoverTrigger>
          <PopoverContent align="start" className="w-80 max-w-(--radix-popover-content-available-width) text-sm">
            {view ? (
              <div className="flex flex-col gap-2">
                <p className="text-fg">{t('chat.memory.about', { used: fmt(view.used), limit: fmt(view.meter.limit), percent: formatPct(view.percent) })}</p>
                <dl className="flex flex-col gap-1 text-xs">
                  {[...view.meter.parts, { name: 'Thinking & answer reserve', tokens: view.meter.reserve }, { name: 'Estimation safety buffer', tokens: view.meter.safety },
                    { name: 'Free space', tokens: Math.max(0, view.meter.limit - view.used - view.meter.reserve - view.meter.safety) }].map((p) => (
                    <div key={p.name} className="flex items-baseline justify-between gap-3"><dt className="min-w-0">{partWord(p.name)}</dt><dd className="shrink-0 tabular-nums">~{fmt(p.tokens)}</dd></div>
                  ))}
                </dl>
                <p className="text-xs text-fg-subtle">{t('chat.memory.estimates', { percent: formatPct(Math.round((view.meter.threshold / view.meter.limit) * 100)) })}</p>
                {view.meter.compactedAt && view.meter.covered > 0 && <p className="text-xs text-fg-subtle">{t.plural('chat.memory.covered', view.meter.covered)}</p>}
              </div>
            ) : <p>{t('chat.memory.notMeasuredBody')}</p>}
          </PopoverContent>
        </Popover>
        {compactable && (
          <Button type="button" size="sm" variant={view && view.level !== 'ok' ? 'secondary' : 'ghost'} disabled={!canCompact} onClick={() => setAsking(true)}>
            <Minimize2 /> {busy ? t('chat.memory.compacting') : t('chat.memory.compact')}
          </Button>
        )}
      </div>
      {warn && <p role="status" data-memory-says="" className={cn(view?.level === 'full' ? 'text-danger' : 'text-warning')}>{warn}</p>}
      {status && <p role="status" className={cn(failed && 'text-danger')}>{status}</p>}
      <AlertDialog open={asking} onOpenChange={setAsking}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>{COMPACT_CONFIRM.title}</AlertDialogTitle>
            <AlertDialogDescription>{COMPACT_CONFIRM.body}</AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>{t('chat.memory.notNow')}</AlertDialogCancel>
            <AlertDialogAction onClick={() => void state.compact()}>{t('chat.memory.compact')}</AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </section>
  );
}
