import { useEffect, useState } from 'react';
import { RefreshCw } from 'lucide-react';
import { cn } from '../lib/utils';
import { Button } from '../components/ui/button';
import { fetchAgentsAudit } from '../data/agents-api';
import type { ParsedAuditEntry } from '../data/agents-parse';
import { runTimeline, stepFailed, type TimelineStep } from '../lib/run-timeline';
import { useT } from '../i18n';
import { formatClockSeconds } from '../i18n/format';
import type { V2Key } from '../i18n/keys';
import '../i18n/agents';
import '../i18n/common';

const PAGE = 100;
const MAX_PAGES = 3;

type Load = { status: 'loading' | 'ready' | 'off' | 'error'; steps: TimelineStep[]; partial: boolean };

function label(s: TimelineStep): V2Key {
  switch (s.kind) {
    case 'start': return s.actor === 'user' ? 'agents.timeline.startedYou' : 'agents.timeline.started';
    case 'model': return s.outcome === 'started' ? 'agents.timeline.modelStarted' : s.outcome === 'ok' ? 'agents.timeline.modelOk'
      : s.outcome === 'yielded' ? 'agents.timeline.modelYielded' : s.outcome === 'refused' ? 'agents.timeline.modelRefused' : 'agents.timeline.unrecorded';
    case 'done': return 'agents.timeline.done';
    case 'failed': return 'agents.timeline.failed';
    case 'cancelled': return s.actor === 'user' ? 'agents.timeline.cancelledYou' : 'agents.timeline.cancelled';
    case 'stopped': return 'agents.timeline.stopped';
    case 'held': return 'agents.timeline.held';
    case 'interrupted': return 'agents.timeline.interrupted';
    default: return 'agents.timeline.unrecorded';
  }
}

/** Technical detail under a step, folded into one quiet line: the model id, a reason code, or an unknown record's own name. */
function detail(s: TimelineStep): string {
  const parts = [s.kind === 'model' ? s.target : null, s.kind === 'other' ? s.action : null, s.kind === 'start' ? null : s.code].filter((x): x is string => !!x);
  return parts.join(' · ');
}

/**
 * One live run's timeline, read from the person's own agent records (GET /api/agents/audit, newest first, up to three pages until the run's
 * start is found). Read again when the run's state changes or on Refresh; no polling. When the records route is off or not allowed the
 * Console's earlier note is shown, unchanged.
 */
export function RunTimeline({ runId, state }: { runId: string; state: string }) {
  const t = useT();
  const [load, setLoad] = useState<Load>({ status: 'loading', steps: [], partial: false });
  const [tick, setTick] = useState(0);
  useEffect(() => {
    let live = true;
    setLoad((l) => ({ ...l, status: 'loading' }));
    (async () => {
      const got: ParsedAuditEntry[] = [];
      let before: number | undefined;
      for (let page = 0; page < MAX_PAGES; page++) {
        const list = await fetchAgentsAudit({ before, limit: PAGE });
        if (list === null) { if (live) setLoad({ status: 'off', steps: [], partial: false }); return; }
        got.push(...list);
        const steps = runTimeline(got, runId);
        if (steps.some((s) => s.kind === 'start') || list.length < PAGE) { if (live) setLoad({ status: 'ready', steps, partial: false }); return; }
        before = Math.min(...list.map((e) => e.id));
      }
      if (live) setLoad({ status: 'ready', steps: runTimeline(got, runId), partial: true });
    })().catch(() => { if (live) setLoad((l) => ({ ...l, status: 'error' })); });
    return () => { live = false; };
  }, [runId, state, tick]);

  if (load.status === 'off') return <p data-testid="console-no-run-detail" className="px-2 py-6 text-sm text-fg-subtle">{t('agents.console.noRunDetail')}</p>;
  return (
    <section aria-label={t('agents.timeline.title')} data-run-timeline className="flex flex-col gap-2 p-1">
      <div className="flex items-center justify-between gap-2">
        <h3 className="px-1 text-xs font-medium text-fg-muted">{t('agents.timeline.title')}</h3>
        <Button type="button" variant="ghost" size="sm" disabled={load.status === 'loading'} onClick={() => setTick((n) => n + 1)}>
          <RefreshCw className="size-3.5" strokeWidth={1.75} aria-hidden /> {t('agents.timeline.refresh')}
        </Button>
      </div>
      {load.status === 'error' && (
        <div role="alert" className="flex flex-wrap items-center gap-2 px-1 text-sm text-danger">
          <span>{t('agents.timeline.failedRead')}</span>
          <Button type="button" variant="outline" size="sm" onClick={() => setTick((n) => n + 1)}>{t('common.tryAgain')}</Button>
        </div>
      )}
      {load.status === 'loading' && load.steps.length === 0 && <p className="px-1 text-sm text-fg-subtle">{t('agents.timeline.reading')}</p>}
      {load.status === 'ready' && load.steps.length === 0 && <p className="px-1 text-sm text-fg-subtle">{t('agents.timeline.empty')}</p>}
      {load.steps.length > 0 && (
        <ol className="flex flex-col">
          {load.steps.map((s) => {
            const extra = detail(s);
            return (
              <li key={s.id} data-step={s.kind} className="flex items-baseline gap-3 border-l border-border py-1.5 pl-3">
                <time dateTime={new Date(s.at).toISOString()} className="shrink-0 font-mono text-xs text-fg-subtle tabular-nums">{formatClockSeconds(s.at, t.locale)}</time>
                <span className="min-w-0 flex-1 text-sm">
                  <span className={cn(stepFailed(s) ? 'text-danger' : 'text-fg')}>{t(label(s))}</span>
                  {extra && <span className="block break-all font-mono text-xs text-fg-subtle">{extra}</span>}
                </span>
              </li>
            );
          })}
        </ol>
      )}
      {load.partial && <p className="px-1 text-xs text-fg-subtle">{t('agents.timeline.partial')}</p>}
    </section>
  );
}
