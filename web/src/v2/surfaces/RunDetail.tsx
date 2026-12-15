import { useEffect, useRef, useState } from 'react';
import { ArrowLeft, TriangleAlert } from 'lucide-react';
import { Badge } from '../components/ui/badge';
import { Button } from '../components/ui/button';
import { Column } from '../shell/SurfaceLayout';
import { go } from '../shell/routes';
import type { AgentTask, TaskLink, TaskState } from '../data/agents-types';
import { useT } from '../i18n';
import '../i18n/agents';
import '../i18n/common';
import { RunTimeline } from './RunTimeline';

const STATE_KEY = {
  running: 'agents.state.running', 'needs-input': 'agents.state.needsInput', queued: 'agents.state.queued', done: 'agents.state.done',
  failed: 'agents.state.failed', cancelled: 'agents.state.cancelled', interrupted: 'agents.state.interrupted',
} as const satisfies Record<TaskState, string>;

/** The parts of a feed item the result page reads. Every point of a brief, the whole body of a result, the alert's source and the runs it links to. */
export interface RunDetailFeedItem {
  id: string;
  kind: 'briefing' | 'alert' | 'update' | 'approval';
  runId?: string;
  when: string;
  title: string;
  points?: string[];
  body?: string;
  source?: string;
  agent?: string;
  action?: string;
  detail?: string;
  links?: TaskLink[];
}

/**
 * #/agents/tasks/<run>: one run in full. What the run produced (every point of a brief, the whole result text, the runs it links to) and what happened
 * to it (the timeline read from the person's own records). The id may also be a feed item's id, for a result that has no run behind it.
 */
export function RunDetail({ id, runs, feedItems, loading, refresh, onOpen }: {
  id: string;
  runs: AgentTask[];
  feedItems: RunDetailFeedItem[];
  loading: boolean;
  /** Reads the lists again. */
  refresh: () => Promise<void>;
  onOpen: (id: string) => void;
}) {
  const t = useT();
  const run = runs.find((r) => r.id === id) ?? null;
  const items = feedItems.filter((f) => f.runId === id || f.id === id);
  const title = items[0]?.title ?? run?.title ?? '';
  const when = items[0]?.when ?? run?.elapsed ?? '';
  const missing = !run && items.length === 0;
  // A task started a moment ago is not in the list the page already holds: read the lists once before saying it is gone.
  const [checkedId, setCheckedId] = useState<string | null>(null);
  const askedFor = useRef<string | null>(null);
  useEffect(() => {
    if (!missing || loading || askedFor.current === id) return;
    askedFor.current = id;
    void refresh().catch(() => undefined).finally(() => setCheckedId(id));
  }, [missing, loading, id, refresh]);
  const reading = loading || (missing && checkedId !== id);

  return (
    <Column width="composer" className="flex flex-col gap-6 py-8">
      <Button variant="ghost" size="sm" className="self-start" onClick={() => go('agents')}>
        <ArrowLeft /> {t('agents.home.backHome')}
      </Button>
      {missing ? (
        <p data-run-detail-missing="" role="status" className="text-sm text-fg-muted">{reading ? t('agents.timeline.reading') : t('agents.run.notFound')}</p>
      ) : (
        <article data-run-detail={id} className="flex flex-col gap-5">
          <header className="flex flex-col gap-1">
            <h2 data-run-detail-title="" className="font-display text-xl">{title}</h2>
            <p className="flex flex-wrap items-center gap-2 text-xs text-fg-subtle">
              {run && <Badge data-run-detail-state={run.state} variant={run.state === 'failed' ? 'destructive' : 'outline'}>{t(STATE_KEY[run.state])}</Badge>}
              {when && <span className="tabular-nums">{when}</span>}
            </p>
          </header>

          {items.length > 0 && (
            <section aria-label={t('agents.run.result')} data-run-detail-result="" className="flex flex-col gap-4">
              <h3 className="text-xs font-medium text-fg-muted">{t('agents.run.result')}</h3>
              {items.map((item) => (
                <div key={item.id} data-run-detail-item={item.kind} className="flex flex-col gap-2 text-sm">
                  {item.kind === 'briefing' && (
                    <ul className="flex list-disc flex-col gap-1.5 pl-5 text-fg">
                      {(item.points ?? []).map((p, i) => <li key={`${i}-${p}`} data-run-detail-point="">{p}</li>)}
                    </ul>
                  )}
                  {(item.kind === 'alert' || item.kind === 'update') && (
                    <p className="whitespace-pre-wrap break-words text-fg">
                      {item.kind === 'alert' && item.source && (
                        <span className="mr-1.5 inline-flex items-center gap-1 text-xs text-warning"><TriangleAlert className="size-3" aria-hidden /> {item.source}</span>
                      )}
                      {item.body}
                    </p>
                  )}
                  {item.kind === 'approval' && (
                    <p className="break-words text-fg-muted">
                      {t('agents.wantsTo', { agent: item.agent || t('agents.agentFallback'), action: item.action || item.title })}
                      {item.detail ? ` · ${item.detail}` : ''}
                    </p>
                  )}
                  {(item.links ?? []).length > 0 && (
                    <div className="flex flex-col gap-1.5">
                      <span className="text-xs text-fg-subtle">{t('agents.run.links')}</span>
                      <div className="flex flex-wrap gap-1.5">
                        {(item.links ?? []).map((l) => (
                          <button
                            key={`${item.id}-${l.id}`}
                            type="button"
                            data-run-detail-link={l.id}
                            onClick={() => onOpen(l.id)}
                            className="inline-flex h-8 max-w-full items-center gap-1.5 rounded-full bg-field px-3 text-xs text-fg-muted transition-colors duration-instant hover:text-fg"
                          >
                            <span className="truncate">{l.title}</span>
                            {l.state && <span className="shrink-0 text-fg-subtle">· {t(STATE_KEY[l.state])}</span>}
                          </button>
                        ))}
                      </div>
                    </div>
                  )}
                </div>
              ))}
            </section>
          )}

          {run && <RunTimeline runId={run.id} state={run.state} />}
        </article>
      )}
    </Column>
  );
}
