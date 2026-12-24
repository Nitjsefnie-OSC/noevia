import { cn } from '../lib/utils';
import type { ActivityState, ModelActivity } from '../data/engine-devices-parse';
import { useT } from '../i18n';
import { formatFixed } from '../i18n/format';
import '../i18n/engine';
import { useReducedMotion } from './LayerStrip';
import { EngineSlots } from './EngineSlots';

// "Right now" on the Engine page's Live section: what each model is doing, as the server's `activity` list says it, and the motion that goes with it.
// Nothing here moves unless the server said a model is busy AND the reading is current; an old or failed reading is still shown,
// without motion and with a line saying so. With reduced motion the same facts are words and a still bar. CSS transforms only, no timers.

const STATE_KEY = { idle: 'engine.now.idle', busy: 'engine.now.busy', loading: 'engine.now.loading', unknown: 'engine.live.notMeasured' } as const satisfies Record<ActivityState, string>;
const DOTS = [0, 1, 2] as const;

/** The muted "?" of a model whose activity could not be read. Decoration: words beside it (or for a screen reader) say "Not measured". */
export function Unknown() {
  return <span aria-hidden data-unknown className="text-fg-muted">?</span>;
}

/** Dots running along a short track: work is going through. Decoration only (the words beside it carry the fact). */
export function Flow({ className }: { className?: string }) {
  const reduced = useReducedMotion();
  return (
    <span aria-hidden data-engine-flow={reduced ? 'still' : 'moving'} className={cn('relative block h-1.5 w-full overflow-hidden rounded-full bg-seg-track', className)}>
      {reduced
        ? <span className="absolute inset-y-0 left-0 w-full bg-seg-kv" />
        : DOTS.map((n) => (
          <span key={n} className="absolute inset-y-0 left-0 w-full animate-engine-flow" style={{ animationDelay: `${n * -0.45}s` }}>
            <span className="block h-full w-1/6 rounded-full bg-seg-kv" />
          </span>
        ))}
    </span>
  );
}

export function EngineNow({ available, loading, activity, live, placementMissing = false }: {
  /** False: the server has no device readings route (404). Null: not known yet or the read failed before any answer. */
  available: boolean | null;
  loading: boolean;
  activity: ModelActivity[] | null;
  /** The reading is current: only then may anything move. */
  live: boolean;
  /** The server has no placement answer, so which device holds a model is not known. */
  placementMissing?: boolean;
}) {
  const t = useT();
  const note = (words: string, id: string) => <p data-now-note={id} className="text-sm text-fg-muted">{words}</p>;
  return (
    <section aria-labelledby="v2-live-now" data-engine-now className="flex flex-col gap-2">
      <h2 id="v2-live-now" className="text-sm font-medium text-fg">{t('engine.now.title')}</h2>
      {available === false ? note(t('engine.now.unavailable'), 'unavailable')
        : available == null ? note(loading ? t('engine.tel.reading') : t('engine.dev.failed'), loading ? 'reading' : 'failed')
        : activity == null ? note(t('engine.now.noActivity'), 'no-activity')
        : activity.length === 0 ? note(t('engine.now.nothing'), 'nothing')
        : (
          <>
            {!live && note(t('engine.now.old'), 'old')}
            <ul className="flex flex-col gap-2">
              {activity.map((a) => {
                const working = live && a.state === 'busy';
                // The speed is of replies that have just finished (it can arrive on an idle row); a busy model has none until its reply ends. An old reading says neither.
                const speed = !live ? null : a.tokensPerSecond != null ? t('engine.now.finished', { speed: t('engine.tune.tokS', { n: formatFixed(a.tokensPerSecond, 1) }) }) : a.state === 'busy' ? t('engine.now.noSpeed') : null;
                return (
                  <li key={`${a.machineId ?? ''}:${a.model}`} data-activity={a.state} data-model={a.model} className="flex min-w-0 flex-col gap-1.5 rounded-lg bg-surface px-3 py-2">
                    <span className="flex min-w-0 flex-wrap items-baseline justify-between gap-x-3">
                      <span className="min-w-0 truncate text-sm font-medium text-fg" title={a.model}>{a.model}</span>
                      <span className={cn('text-sm tabular-nums', working ? 'font-medium text-fg' : 'text-fg-muted')}>
                        {a.state === 'unknown' && <><Unknown /> </>}
                        {t(STATE_KEY[a.state])}
                        {speed && <> · {speed}</>}
                      </span>
                    </span>
                    {working && <Flow />}
                    <EngineSlots activity={a} className="pt-1" />
                  </li>
                );
              })}
            </ul>
            {placementMissing && note(t('engine.now.noPlacement'), 'no-placement')}
          </>
        )}
    </section>
  );
}
