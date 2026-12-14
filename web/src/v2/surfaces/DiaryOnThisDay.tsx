import { useEffect, useState } from 'react';
import { plainError } from '../lib/errors';
import { Button } from '../components/ui/button';
import { dayTitle } from '../lib/diary-model';
import { yearsAgo, type OnThisDayEntry } from '../lib/diary-on-this-day';
import { fetchOnThisDay } from '../data/diary-api';
import { useT } from '../i18n';
import '../i18n/diary';

type State = { kind: 'loading' } | { kind: 'ready'; cards: OnThisDayEntry[] } | { kind: 'error'; message: string };

/**
 * "On this day": the person's own entries from this month and day in earlier years (GET /api/diary/on-this-day, the date taken
 * in the browser's time zone). Each card has the year, how long ago it was, a short excerpt and a link that opens that day.
 * With nothing to show it says so plainly; a failed read says it failed and offers to try again, and is never shown as empty.
 */
export function DiaryOnThisDay({ today, refresh, onOpen }: { today: string; refresh: number; onOpen: (day: string) => void }) {
  const t = useT();
  const [state, setState] = useState<State>({ kind: 'loading' });
  const [attempt, setAttempt] = useState(0);
  const thisYear = Number(today.slice(0, 4));

  useEffect(() => {
    let live = true;
    setState((s) => (s.kind === 'ready' ? s : { kind: 'loading' }));
    fetchOnThisDay(thisYear)
      .then((cards) => { if (live) setState({ kind: 'ready', cards }); })
      .catch((e: unknown) => { if (live) setState({ kind: 'error', message: plainError(e, t('diary.otd.error')) }); });
    return () => { live = false; };
  }, [attempt, refresh, thisYear]);

  return (
    <section aria-labelledby="diary-otd-title" data-diary-on-this-day className="flex flex-col gap-3">
      <h2 id="diary-otd-title" className="text-sm font-medium text-fg">{t('diary.otd.title')}</h2>
      {state.kind === 'loading' && <p role="status" className="text-sm text-fg-subtle">{t('diary.otd.reading')}</p>}
      {state.kind === 'error' && (
        <div role="alert" className="flex flex-wrap items-center gap-2 rounded-md bg-surface px-3 py-2 text-sm text-danger">
          <span className="flex-1">{state.message}</span>
          <Button size="sm" variant="outline" onClick={() => setAttempt((n) => n + 1)}>{t('diary.otd.retry')}</Button>
        </div>
      )}
      {state.kind === 'ready' && state.cards.length === 0 && (
        <div className="flex flex-col gap-1 rounded-lg bg-surface px-4 py-3">
          <p className="text-sm font-medium text-fg">{t('diary.otd.empty')}</p>
          <p className="text-xs text-fg-subtle">{t('diary.otd.emptyHint')}</p>
        </div>
      )}
      {state.kind === 'ready' && state.cards.length > 0 && (
        <ul className="grid list-none grid-cols-1 gap-3 p-0 sm:grid-cols-2 lg:grid-cols-3">
          {state.cards.map((c) => (
            <li key={c.day} data-otd-card className="flex flex-col gap-2 rounded-lg bg-surface p-4">
              <div className="flex items-baseline justify-between gap-2">
                <span data-otd-year className="text-lg font-semibold text-fg">{c.year}</span>
                <span className="text-xs text-fg-subtle">{t.plural('diary.otd.ago', yearsAgo(c, thisYear))}</span>
              </div>
              <p className="break-words text-sm text-fg-muted">{c.excerpt}</p>
              <a
                href="#/diary"
                className="mt-auto inline-flex min-h-11 items-center self-start text-sm font-medium text-brand underline-offset-2 hover:underline"
                aria-label={t('diary.otd.openLabel', { date: dayTitle(c.day, today, t.locale) })}
                onClick={(e) => { e.preventDefault(); onOpen(c.day); }}
              >{t('diary.otd.open')}</a>
            </li>
          ))}
        </ul>
      )}
    </section>
  );
}
